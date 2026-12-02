//! M2b 契约测试：抽检批次的每个接口，契约声明的全部状态码都被请求到，响应体按契约 schema 校验（401 由
//! contract.rs 的 `every_protected_operation_requires_auth` 覆盖），两种任务（review_promote、review_revoke）的
//! Job 与结果；以及真实 SQLite 上的场景：入批条件与确定性抽样、按动作的结论、decidable 与 excluded、提前
//! 失败、升级资格与 batch_pass、撤销恢复入批 protected、事后缺陷、取消、`AssetFilter.review_batch`、
//! `Baseline.review_batch`、事件，以及升级 / 撤销任务中途重启后续跑不重复修订。

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use descrit_app::testing::FakeModels;
use descrit_domain::{AssetId, sample_count, sample_order};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const BATCHES: &str = "/api/review-batches";
const PREVIEW: &str = "/api/review-batches/preview";
const ONE: &str = "/api/review-batches/{batch_id}";
const MEMBERS: &str = "/api/review-batches/{batch_id}/members";
const DECIDE: &str = "/api/review-batches/{batch_id}/decide";
const CANCEL: &str = "/api/review-batches/{batch_id}/cancel";
const REVOKE: &str = "/api/review-batches/{batch_id}/revoke";
const MISSING_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const QUIET: Duration = Duration::from_millis(300);

async fn fake_server() -> TestServer {
    TestServer::start_with(Options {
        models: Some(Arc::new(FakeModels::default())),
        batch_interval: Some(Duration::from_millis(50)),
        ..Options::default()
    })
    .await
}

/// `n` 张新图片导入后经标注任务自动填充（tags 与 rating）为未保护的草稿，按 asset_id 排序。
async fn drafts(s: &TestServer, dir: &str, n: u8, seed: u8) -> Vec<String> {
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
    let ids: Vec<String> = all(s.assets(json!({})).await)
        .difference(&before)
        .cloned()
        .collect();
    assert_eq!(ids.len(), usize::from(n));
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": ids},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": descrit_app::testing::TEST_MODEL}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["result"]["auto_filled"], u64::from(n) * 2, "{job}");
    for id in &ids {
        assert_eq!(baseline(s, id).await["review_state"], "draft");
    }
    ids
}

async fn baseline(s: &TestServer, asset: &str) -> Value {
    let (st, b) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

/// 人工提交（自动带上 expected_revision），返回 BaselineCommitResult。
async fn commit(s: &TestServer, asset: &str, mut body: Value) -> Value {
    body["expected_revision"] = baseline(s, asset).await["revision"].clone();
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
            body,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    r
}

/// 只确认、不修改内容。
async fn confirm(s: &TestServer, asset: &str) -> Value {
    let content = baseline(s, asset).await["content"].clone();
    commit(s, asset, json!({"action": "verify", "content": content})).await
}

/// 当前内容加一个词条后 verify 或 save_draft。
async fn edit(s: &TestServer, asset: &str, action: &str, extra: &str) -> Value {
    let mut content = baseline(s, asset).await["content"].clone();
    content["tags"].as_array_mut().unwrap().push(json!(extra));
    commit(s, asset, json!({"action": action, "content": content})).await
}

fn empty_content() -> Value {
    json!({"tags": [], "nl": null, "nl_links": [], "rating": null, "items": []})
}

async fn create(s: &TestServer, ids: &[String], rate: f64, threshold: f64, seed: &str) -> Value {
    let (st, b) = s
        .post(
            BATCHES,
            BATCHES,
            json!({"title": "契约批次", "selection": {"kind": "ids", "ids": ids},
                   "sample_rate": rate, "pass_threshold": threshold, "sample_seed": seed}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    b
}

fn path(template: &str, id: &str) -> String {
    template.replace("{batch_id}", id)
}

async fn batch(s: &TestServer, id: &str) -> Value {
    let (st, b) = s.get(ONE, &path(ONE, id)).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

async fn act(s: &TestServer, template: &str, id: &str) -> (StatusCode, Value) {
    s.json(Method::POST, template, &path(template, id), None)
        .await
}

/// 全部成员（逐页，limit 3）。
async fn members(s: &TestServer, id: &str, query: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut p = format!("{}?limit=3&{query}", path(MEMBERS, id));
        if let Some(c) = &cursor {
            p.push_str(&format!("&cursor={c}"));
        }
        let (st, page) = s.get(MEMBERS, &p).await;
        assert_eq!(st, StatusCode::OK, "{page}");
        out.extend(page["items"].as_array().unwrap().iter().cloned());
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => return out,
        }
    }
}

fn ids_of(items: &[Value]) -> Vec<String> {
    items
        .iter()
        .map(|m| m["asset_id"].as_str().unwrap().to_string())
        .collect()
}

/// 抽中与未抽中的成员（各自按 asset_id）。
async fn split(s: &TestServer, id: &str) -> (Vec<String>, Vec<String>) {
    (
        ids_of(&members(s, id, "sampled=true").await),
        ids_of(&members(s, id, "sampled=false").await),
    )
}

async fn revisions(s: &TestServer, asset: &str) -> Vec<Value> {
    let (st, page) = s
        .get(
            "/api/assets/{asset_id}/baseline/revisions",
            &format!("/api/assets/{asset}/baseline/revisions?limit=200"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    page["items"].as_array().unwrap().clone()
}

async fn query_total(s: &TestServer, filter: Value) -> u64 {
    let (st, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": filter}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    page["total"].as_u64().unwrap()
}

async fn move_assets(s: &TestServer, op: &str, ids: &[&String]) {
    let p = format!("/api/assets/{op}");
    let (st, r) = s
        .post(&p, &p, json!({"selection": {"kind": "ids", "ids": ids}}))
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

async fn issues_of(s: &TestServer, kind: &str) -> Vec<Value> {
    let p =
        format!("/api/issues?kind={kind}&status=open&status=dismissed&status=resolved&limit=100");
    let (st, page) = s.get("/api/issues", &p).await;
    assert_eq!(st, StatusCode::OK, "{page}");
    page["items"].as_array().unwrap().clone()
}

fn batches_changed(id: &str) -> impl Fn(&[Value]) -> bool + '_ {
    move |e: &[Value]| {
        e.iter().any(|e| {
            e["type"] == "review_batches.changed"
                && e["batch_ids"].as_array().unwrap().iter().any(|b| b == id)
        })
    }
}

/// 读掉已经到达的事件（直到一段时间内没有新的）。
async fn drain(events: &mut Events) {
    while events.next(QUIET).await.is_some() {}
}

/// 抽中的集合 = sha256(seed ‖ asset_id) 升序的前 k 个（与 domain 的固定测试向量同一实现）。
fn expected_sampled(seed: &str, eligible: &[String], rate: f64) -> Vec<String> {
    let ids: Vec<AssetId> = eligible
        .iter()
        .map(|a| AssetId::parse(a).unwrap())
        .collect();
    let order = sample_order(seed, &ids);
    let mut chosen: Vec<String> = order[..sample_count(ids.len(), rate)]
        .iter()
        .map(|&i| eligible[i].clone())
        .collect();
    chosen.sort();
    chosen
}

/// 八个接口的每个状态码（列表与成员的 400、发起的 400 / 409、决定 / 取消 / 撤销的 404 / 409 与升级任务进行中的
/// 409），两种任务的 Job（kind、subject、result），以及发起、结论、决定、取消、撤销与任务进度的事件。
#[tokio::test]
async fn review_batches_every_status() {
    let mut server = fake_server().await;
    let d = drafts(&server, "contract", 8, 0).await;
    let s = &server;
    // d[6] 进回收站（inactive），d[7] 已确认（state）
    move_assets(s, "trash", &[&d[6]]).await;
    confirm(s, &d[7]).await;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();

    // 列表：200 / 400
    let (st, page) = s.get(BATCHES, BATCHES).await;
    assert_eq!(
        (st, &page),
        (StatusCode::OK, &json!({"items": [], "next_cursor": null}))
    );
    for bad in ["?status=bogus", "?limit=0", "?limit=201", "?cursor=zz"] {
        let (st, e) = s.get(BATCHES, &format!("{BATCHES}{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }

    // 预览：200 / 400（不存在的 ID 计入 inactive）
    let missing = format!("{:064x}", 1);
    let mut all = d.clone();
    all.push(missing.clone());
    let (st, p) = s
        .post(
            PREVIEW,
            PREVIEW,
            json!({"selection": {"kind": "ids", "ids": all}, "sample_rate": 0.5}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(
        p,
        json!({"eligible": 6, "skipped": {"state": 1, "in_open_batch": 0, "inactive": 2}, "sample_count": 3})
    );
    let (st, p) = s
        .post(
            PREVIEW,
            PREVIEW,
            json!({"selection": {"kind": "filter", "filter": {"review_states": ["draft"]}}, "sample_rate": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(
        (p["eligible"].as_u64(), p["sample_count"].as_u64()),
        (Some(6), Some(6))
    );
    for bad in [
        json!({"selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0}),
        json!({"selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 1.5}),
        json!({"selection": {"kind": "ids", "ids": []}, "sample_rate": 0.5}),
        json!({"sample_rate": 0.5}),
        json!({"selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "x": 1}),
    ] {
        let (st, e) = s.post(PREVIEW, PREVIEW, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }

    // 发起：201 / 400 / 409
    let mut selection = d.clone();
    selection.push(missing.clone());
    let b = create(s, &selection, 0.5, 0.8, "contract").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    assert_eq!(b["status"], "open");
    assert_eq!(
        (b["member_count"].as_u64(), b["sampled_count"].as_u64()),
        (Some(6), Some(3))
    );
    assert_eq!(b["verdicts"], json!({"pending": 3, "pass": 0, "fixed": 0}));
    assert_eq!(
        (b["defect_threshold"].as_f64(), b["sample_seed"].as_str()),
        (Some(0.2), Some("contract")),
        "缺陷阈值默认 max(1 − 0.8, 0.01)"
    );
    assert_eq!(
        (
            &b["decidable"],
            &b["outcome_if_decided"],
            &b["pass_rate"],
            &b["job_id"],
            &b["issue_id"]
        ),
        (
            &json!(false),
            &Value::Null,
            &Value::Null,
            &Value::Null,
            &Value::Null
        )
    );
    events.collect_until(batches_changed(&id)).await;
    let (sampled, unsampled) = split(s, &id).await;
    assert_eq!(
        sampled,
        expected_sampled("contract", &d[..6], 0.5),
        "确定性抽样"
    );
    assert_eq!(unsampled.len(), 3);
    for bad in [
        json!({"title": "", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "pass_threshold": 0.9}),
        json!({"title": "x".repeat(121), "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "pass_threshold": 0.9}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0, "pass_threshold": 0.9}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "pass_threshold": 1.1}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "pass_threshold": 0.9, "defect_threshold": 0}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "pass_threshold": 0.9, "sample_seed": ""}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "pass_threshold": 0.9, "sample_seed": "s".repeat(65)}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": []}, "sample_rate": 0.5, "pass_threshold": 0.9}),
        json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0]]}, "sample_rate": 0.5, "pass_threshold": 0.9, "x": 1}),
    ] {
        let (st, e) = s.post(BATCHES, BATCHES, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    // 没有可以入批的资源（已在 open 批次中、已确认、在回收站）：409
    let (st, e) = s
        .post(
            BATCHES,
            BATCHES,
            json!({"title": "t", "selection": {"kind": "ids", "ids": [&d[0], &d[6], &d[7]]},
                   "sample_rate": 0.5, "pass_threshold": 0.9}),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    let (_, p) = s
        .post(
            PREVIEW,
            PREVIEW,
            json!({"selection": {"kind": "ids", "ids": [&d[0], &d[6], &d[7]]}, "sample_rate": 0.5}),
        )
        .await;
    assert_eq!(
        p,
        json!({"eligible": 0, "skipped": {"state": 1, "in_open_batch": 1, "inactive": 1}, "sample_count": 0})
    );

    // 详情：200 / 404
    assert_eq!(batch(s, &id).await, b);
    for bad in [MISSING_ULID, "not-a-ulid"] {
        let (st, _) = s.get(ONE, &path(ONE, bad)).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }
    // 成员：200 / 400 / 404
    let all_members = members(s, &id, "").await;
    assert_eq!(
        ids_of(&all_members),
        [sampled.clone(), unsampled.clone()].concat(),
        "抽中的在前，各自按 asset_id"
    );
    assert_eq!(all_members[0]["verdict"], "pending");
    assert_eq!(all_members[5]["verdict"], Value::Null);
    assert_eq!(members(s, &id, "verdict=pending").await.len(), 3);
    assert!(
        members(s, &id, "sampled=false&verdict=pass")
            .await
            .is_empty()
    );
    for bad in [
        "sampled=maybe",
        "verdict=bogus",
        "limit=0",
        "limit=1001",
        "cursor=zz",
    ] {
        let (st, e) = s
            .get(MEMBERS, &format!("{}?{bad}", path(MEMBERS, &id)))
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    for bad in [MISSING_ULID, "not-a-ulid"] {
        let (st, _) = s.get(MEMBERS, &path(MEMBERS, bad)).await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }

    // 决定：还有 pending 的成员 409；记录结论（batch_verdict、Baseline.review_batch）后 200
    let (st, _) = act(s, DECIDE, &id).await;
    assert_eq!(st, StatusCode::CONFLICT);
    drain(&mut events).await;
    for a in &sampled {
        let r = confirm(s, a).await;
        assert_eq!(r["batch_verdict"], "pass");
        let rb = &r["baseline"]["review_batch"];
        assert_eq!(
            (
                &rb["batch_id"],
                &rb["status"],
                &rb["sampled"],
                &rb["verdict"]
            ),
            (&json!(id), &json!("open"), &json!(true), &json!("pass"))
        );
        events.collect_until(batches_changed(&id)).await;
    }
    let rb = baseline(s, &unsampled[0]).await["review_batch"].clone();
    assert_eq!(
        (&rb["sampled"], &rb["verdict"], &rb["title"]),
        (&json!(false), &Value::Null, &json!("契约批次"))
    );
    let b = batch(s, &id).await;
    assert_eq!(
        (&b["decidable"], &b["outcome_if_decided"]),
        (&json!(true), &json!("passed"))
    );
    assert_eq!(b["pass_rate"], 1.0);
    let (st, page) = s
        .get(BATCHES, &format!("{BATCHES}?status=open&status=passed"))
        .await;
    assert_eq!(
        (st, page["items"].as_array().unwrap().len()),
        (StatusCode::OK, 1)
    );
    drain(&mut events).await;
    let (st, b) = act(s, DECIDE, &id).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    assert_eq!(b["status"], "passed");
    assert!(b["decided_at"].is_string());
    let job_id = b["job_id"].as_str().unwrap().to_string();
    let job = s.wait_job(&job_id).await;
    assert_eq!(
        (&job["kind"], &job["subject"], &job["status"]),
        (&json!("review_promote"), &json!("契约批次"), &json!("done"))
    );
    assert_eq!(
        job["result"],
        json!({"kind": "review_promote", "changed": 3, "skipped": 0})
    );
    let (st, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{job_id}/items"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{items}");
    assert_eq!(items["items"].as_array().unwrap().len(), 3);
    // 任务的事件：baseline.changed、assets.changed、library.changed、review_batches.changed
    let seen = events
        .collect_until(|e| {
            ["baseline.changed", "assets.changed", "library.changed"]
                .iter()
                .all(|t| e.iter().any(|x| x["type"] == *t))
                && e.iter()
                    .filter(|x| x["type"] == "review_batches.changed")
                    .count()
                    >= 2
        })
        .await;
    let revised: BTreeSet<String> = seen
        .iter()
        .filter(|e| e["type"] == "baseline.changed")
        .flat_map(|e| e["items"].as_array().unwrap().clone())
        .map(|i| i["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(revised, unsampled.iter().cloned().collect());
    for (st, _) in [act(s, DECIDE, &id).await, act(s, CANCEL, &id).await] {
        assert_eq!(st, StatusCode::CONFLICT, "不是 open");
    }

    // 取消：200 / 409 / 404
    move_assets(s, "restore", &[&d[6]]).await;
    let c = create(s, &d[6..7], 1.0, 0.9, "cancel").await;
    let cid = c["batch_id"].as_str().unwrap().to_string();
    let (st, c) = act(s, CANCEL, &cid).await;
    assert_eq!((st, &c["status"]), (StatusCode::OK, &json!("cancelled")));
    assert!(c["closed_at"].is_string() && c["decided_at"].is_null());
    events.collect_until(batches_changed(&cid)).await;
    for t in [CANCEL, DECIDE, REVOKE] {
        let (st, _) = act(s, t, &cid).await;
        assert_eq!(st, StatusCode::CONFLICT, "{t}: cancelled");
    }
    for t in [DECIDE, CANCEL, REVOKE] {
        for bad in [MISSING_ULID, "not-a-ulid"] {
            let (st, e) = act(s, t, bad).await;
            assert_eq!(st, StatusCode::NOT_FOUND, "{t} {bad}: {e}");
        }
    }

    // 撤销：升级任务仍在排队时 409（cpu 槽位为 0，任务停在 queued）
    let q = create(s, &d[6..7], 1.0, 0.9, "queued").await;
    let qid = q["batch_id"].as_str().unwrap().to_string();
    confirm(s, &d[6]).await;
    drop(events);
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let s = &server;
    let (st, q) = act(s, DECIDE, &qid).await;
    assert_eq!((st, &q["status"]), (StatusCode::OK, &json!("passed")));
    let promote = q["job_id"].as_str().unwrap().to_string();
    let (_, job) = s
        .get("/api/jobs/{job_id}", &format!("/api/jobs/{promote}"))
        .await;
    assert_eq!(job["status"], "queued");
    let (st, e) = act(s, REVOKE, &qid).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let s = &server;
    let job = s.wait_job(&promote).await;
    assert_eq!(
        job["result"],
        json!({"kind": "review_promote", "changed": 0, "skipped": 0})
    );
    let (st, q) = act(s, REVOKE, &qid).await;
    assert_eq!((st, &q["status"]), (StatusCode::OK, &json!("revoked")));

    // 撤销第一个批次：200，任务 review_revoke；再撤销 409
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    let (st, b) = act(s, REVOKE, &id).await;
    assert_eq!(
        (st, &b["status"]),
        (StatusCode::OK, &json!("revoked")),
        "{b}"
    );
    assert!(b["closed_at"].is_string());
    let revoke = b["job_id"].as_str().unwrap().to_string();
    assert_ne!(revoke, job_id, "job_id 为最近一次的任务");
    let job = s.wait_job(&revoke).await;
    assert_eq!(
        (&job["kind"], &job["subject"]),
        (&json!("review_revoke"), &json!("契约批次"))
    );
    assert_eq!(
        job["result"],
        json!({"kind": "review_revoke", "changed": 3, "skipped": 0})
    );
    events
        .collect_until(|e| {
            batches_changed(&id)(e) && e.iter().any(|x| x["type"] == "baseline.changed")
        })
        .await;
    let (st, _) = act(s, REVOKE, &id).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let b = batch(s, &id).await;
    assert_eq!(
        b["promotion"],
        json!({"promoted": 3, "skipped": 0, "revoked": 3, "still_sampled": 0})
    );
    let (st, page) = s.get(BATCHES, &format!("{BATCHES}?limit=1")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(page["next_cursor"].is_string());
    drop(events);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 抽检批次的生命周期（真实 SQLite）：按动作的结论（含内容为空的 verify → fixed、存草稿后回退）、excluded 与提前失败、
/// batch_failed 问题；升级资格（修订变化、状态变化、回收站各一例）、batch_pass 修订、`AssetFilter.review_batch`、
/// 事后缺陷（每个资源一次、至少 3 个）与 batch_defects、撤销时问题自动解决与入批 protected 的恢复、取消；
/// 成员进出回收站推送 review_batches.changed。
#[tokio::test]
async fn batch_lifecycle_on_sqlite() {
    let mut server = fake_server().await;
    let f = drafts(&server, "fail", 6, 50).await;
    let p = drafts(&server, "pass", 12, 100).await;
    let c = drafts(&server, "cancel", 3, 150).await;
    let s = &server;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();

    // ---------- 提前失败 ----------
    let fb = create(s, &f, 1.0, 0.65, "fail").await;
    let fid = fb["batch_id"].as_str().unwrap().to_string();
    assert_eq!(confirm(s, &f[0]).await["batch_verdict"], "pass");
    // 内容为空的 verify：结果为 empty，按动作记录 fixed
    let r = commit(
        s,
        &f[1],
        json!({"action": "verify", "content": empty_content()}),
    )
    .await;
    assert_eq!(
        (&r["batch_verdict"], &r["baseline"]["review_state"]),
        (&json!("fixed"), &json!("empty"))
    );
    assert_eq!(
        edit(s, &f[2], "verify", "fixed").await["batch_verdict"],
        "fixed"
    );
    // 存草稿不记录；回退到入批修订记 pass
    let entry = baseline(s, &f[5]).await["revision"].clone();
    assert_eq!(
        edit(s, &f[5], "save_draft", "x").await["batch_verdict"],
        Value::Null
    );
    let r = commit(s, &f[5], json!({"action": "revert", "to_revision": entry})).await;
    assert_eq!(r["batch_verdict"], "pass");
    let b = batch(s, &fid).await;
    assert_eq!(b["verdicts"], json!({"pending": 2, "pass": 2, "fixed": 2}));
    assert_eq!(b["decidable"], false, "(2 + 2) / 6 ≥ 0.65");
    // 抽中、pending 的成员进回收站：excluded，S = 5，(2 + 1) / 5 < 0.65 → 可以提前判定失败
    drain(&mut events).await;
    move_assets(s, "trash", &[&f[3]]).await;
    events.collect_until(batches_changed(&fid)).await;
    let b = batch(s, &fid).await;
    assert_eq!(
        (
            &b["excluded"],
            &b["decidable"],
            &b["outcome_if_decided"],
            &b["pass_rate"]
        ),
        (&json!(1), &json!(true), &json!("failed"), &json!(0.4))
    );
    move_assets(s, "restore", &[&f[3]]).await;
    events.collect_until(batches_changed(&fid)).await;
    assert_eq!(batch(s, &fid).await["decidable"], false);
    move_assets(s, "trash", &[&f[3]]).await;
    events.collect_until(batches_changed(&fid)).await;
    drain(&mut events).await;
    let (st, b) = act(s, DECIDE, &fid).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("failed")));
    assert!(b["job_id"].is_null());
    events
        .collect_until(|e| {
            batches_changed(&fid)(e) && e.iter().any(|x| x["type"] == "issues.changed")
        })
        .await;
    let failed = issues_of(s, "batch_failed").await;
    assert_eq!(failed.len(), 1);
    assert_eq!(
        (
            &failed[0]["status"],
            &failed[0]["pass_rate"],
            &failed[0]["pass_threshold"]
        ),
        (&json!("open"), &json!(0.4), &json!(0.65)),
        "合格率为决定时的快照"
    );
    assert_eq!(
        failed[0]["batch"],
        json!({"batch_id": fid, "title": "契约批次", "status": "failed"})
    );
    assert_eq!(b["issue_id"], failed[0]["issue_id"]);
    // batch_failed 只能手动解决：resolve 推送 issues.changed，resolved_by 为 human；批次不再指向它
    drain(&mut events).await;
    let (st, r) = s
        .post(
            "/api/issues/resolve",
            "/api/issues/resolve",
            json!({"selection": {"kind": "ids", "ids": [failed[0]["issue_id"]]}}),
        )
        .await;
    assert_eq!((st, &r["count"]), (StatusCode::OK, &json!(1)), "{r}");
    events
        .collect_until(|e| e.iter().any(|x| x["type"] == "issues.changed"))
        .await;
    let failed = issues_of(s, "batch_failed").await;
    assert_eq!(
        (&failed[0]["status"], &failed[0]["resolved_by"]),
        (&json!("resolved"), &json!("human"))
    );
    assert_eq!(batch(s, &fid).await["issue_id"], Value::Null);
    // 仍为 pending 的成员保持原样；名额释放
    let m = members(s, &fid, "verdict=pending").await;
    assert_eq!(ids_of(&m), [f[3].clone(), f[4].clone()]);
    assert_eq!(baseline(s, &f[4]).await["review_batch"], Value::Null);
    assert_eq!(
        confirm(s, &f[4]).await["batch_verdict"],
        Value::Null,
        "决定之后不再记录"
    );

    // ---------- 通过、升级、事后缺陷、撤销 ----------
    // 两个入批时为 protected 的草稿
    for a in &p[10..] {
        edit(s, a, "save_draft", "manual").await;
    }
    let pb = create(s, &p, 0.25, 0.9, "pass").await;
    let pid = pb["batch_id"].as_str().unwrap().to_string();
    let (sampled, unsampled) = split(s, &pid).await;
    assert_eq!(sampled, expected_sampled("pass", &p, 0.25));
    // 同一资源同时至多在一个 open 批次中
    let (_, pre) = s
        .post(
            PREVIEW,
            PREVIEW,
            json!({"selection": {"kind": "ids", "ids": &p}, "sample_rate": 0.1}),
        )
        .await;
    assert_eq!(pre["skipped"]["in_open_batch"], 12);
    for a in &sampled {
        confirm(s, a).await;
    }
    // AssetFilter.review_batch
    let rbf = |extra: Value| {
        let mut f = json!({"batch_id": pid});
        for (k, v) in extra.as_object().unwrap() {
            f[k] = v.clone();
        }
        json!({"review_batch": f})
    };
    assert_eq!(query_total(s, rbf(json!({}))).await, 12);
    assert_eq!(query_total(s, rbf(json!({"sampled": true}))).await, 3);
    assert_eq!(query_total(s, rbf(json!({"sampled": false}))).await, 9);
    assert_eq!(query_total(s, rbf(json!({"verdicts": ["pass"]}))).await, 3);
    assert_eq!(
        query_total(s, rbf(json!({"verdicts": ["pending", "fixed"]}))).await,
        0
    );
    let mut combined = rbf(json!({"sampled": false}));
    combined["review_states"] = json!(["draft"]);
    combined["protected"] = json!(true);
    let protected_unsampled: Vec<&String> =
        p[10..].iter().filter(|a| unsampled.contains(a)).collect();
    assert!(
        !protected_unsampled.is_empty(),
        "测试数据：至少一个未抽中的 protected 草稿"
    );
    assert_eq!(
        query_total(s, combined).await,
        protected_unsampled.len() as u64
    );
    assert_eq!(
        query_total(s, json!({"review_batch": {"batch_id": MISSING_ULID}})).await,
        0
    );
    // 升级资格：修订变化（人工保存）、状态变化（已确认）、回收站；其余（含 protected 的）升级
    let manipulated: Vec<String> = unsampled
        .iter()
        .filter(|a| !p[10..].contains(a))
        .take(3)
        .cloned()
        .collect();
    edit(s, &manipulated[0], "save_draft", "edited").await;
    confirm(s, &manipulated[1]).await;
    move_assets(s, "trash", &[&manipulated[2]]).await;
    let eligible: Vec<String> = unsampled
        .iter()
        .filter(|a| !manipulated.contains(a))
        .cloned()
        .collect();
    let before: Vec<Value> = {
        let mut v = Vec::new();
        for a in &eligible {
            v.push(baseline(s, a).await);
        }
        v
    };
    let (st, b) = act(s, DECIDE, &pid).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("passed")));
    let job = s.wait_job(b["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "review_promote", "changed": eligible.len(), "skipped": 3})
    );
    for (a, old) in eligible.iter().zip(&before) {
        let now = baseline(s, a).await;
        assert_eq!(now["revision"], old["revision"].as_u64().unwrap() + 1);
        assert_eq!(now["content"], old["content"], "内容不变");
        assert_eq!(
            (&now["review_state"], &now["protected"]),
            (&json!("sampled"), &json!(false))
        );
        assert_eq!(
            (
                &now["review_batch"]["batch_id"],
                &now["review_batch"]["status"],
                &now["review_batch"]["sampled"]
            ),
            (&json!(pid), &json!("passed"), &json!(false))
        );
        let revs = revisions(s, a).await;
        assert_eq!(
            (
                &revs[0]["action"],
                &revs[0]["actor"],
                &revs[0]["review_state"]
            ),
            (
                &json!("batch_pass"),
                &json!(format!("batch:{pid}")),
                &json!("sampled")
            )
        );
    }
    let ms = members(s, &pid, "sampled=false").await;
    for m in &ms {
        let a = m["asset_id"].as_str().unwrap().to_string();
        let want = if manipulated.contains(&a) {
            "skipped"
        } else {
            "promoted"
        };
        assert_eq!(m["promotion"], want, "{a}");
    }
    let b = batch(s, &pid).await;
    let n = eligible.len() as u64;
    assert_eq!(
        b["promotion"],
        json!({"promoted": n, "skipped": 3, "revoked": 0, "still_sampled": n})
    );
    assert_eq!(b["defect_rate"], 0.0);
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats["by_review_state"]["sampled"], n, "{stats}");
    // 事后缺陷：只确认不修改不算；同一资源修改两次只计一次；存草稿算；不足 3 个不开问题
    let mut promoted = eligible.clone();
    promoted.sort_by_key(|a| p[10..].contains(a)); // protected 的排在最后，留给撤销
    drain(&mut events).await;
    confirm(s, &promoted[0]).await;
    events.collect_until(batches_changed(&pid)).await;
    edit(s, &promoted[1], "verify", "d1").await;
    edit(s, &promoted[1], "verify", "d1b").await;
    edit(s, &promoted[2], "save_draft", "d2").await;
    let b = batch(s, &pid).await;
    assert_eq!(
        (&b["defects"], &b["issue_id"]),
        (&json!(2), &Value::Null),
        "至少 3 个"
    );
    assert_eq!(b["promotion"]["still_sampled"], n - 3);
    drain(&mut events).await;
    commit(s, &promoted[3], json!({"action": "clear"})).await;
    events
        .collect_until(|e| {
            batches_changed(&pid)(e) && e.iter().any(|x| x["type"] == "issues.changed")
        })
        .await;
    let defects = issues_of(s, "batch_defects").await;
    assert_eq!(defects.len(), 1);
    assert_eq!(
        (
            &defects[0]["status"],
            &defects[0]["defects"],
            &defects[0]["promoted"],
            &defects[0]["defect_threshold"]
        ),
        (&json!("open"), &json!(3), &json!(n), &json!(0.1))
    );
    let b = batch(s, &pid).await;
    assert_eq!(b["issue_id"], defects[0]["issue_id"]);
    assert_eq!(b["defect_rate"], 3.0 / n as f64);
    // 撤销：问题自动解决；仍因本批次处于 sampled 的（protected 的那个）回到 draft 并恢复 protected
    drain(&mut events).await;
    let (st, b) = act(s, REVOKE, &pid).await;
    assert_eq!(
        (st, &b["status"], &b["issue_id"]),
        (StatusCode::OK, &json!("revoked"), &Value::Null)
    );
    let defects = issues_of(s, "batch_defects").await;
    assert_eq!(
        (&defects[0]["status"], &defects[0]["resolved_by"]),
        (&json!("resolved"), &json!("system"))
    );
    let job = s.wait_job(b["job_id"].as_str().unwrap()).await;
    let still = n - 4;
    assert_eq!(
        job["result"],
        json!({"kind": "review_revoke", "changed": still, "skipped": 4})
    );
    let last = promoted.last().unwrap();
    assert!(p[10..].contains(last), "测试数据：protected 的成员升级过");
    let now = baseline(s, last).await;
    assert_eq!(
        (
            &now["review_state"],
            &now["protected"],
            &now["review_batch"]
        ),
        (&json!("draft"), &json!(true), &Value::Null)
    );
    let revs = revisions(s, last).await;
    assert_eq!(
        (&revs[0]["action"], &revs[0]["actor"], &revs[0]["protected"]),
        (
            &json!("batch_revoke"),
            &json!(format!("batch:{pid}")),
            &json!(true)
        )
    );
    assert_eq!(revs[1]["action"], "batch_pass");
    assert_eq!(
        baseline(s, &promoted[0]).await["review_state"],
        "verified",
        "撤销时跳过"
    );
    let b = batch(s, &pid).await;
    assert_eq!(
        b["promotion"],
        json!({"promoted": n, "skipped": 3, "revoked": still, "still_sampled": 0})
    );
    events
        .collect_until(|e| {
            batches_changed(&pid)(e) && e.iter().any(|x| x["type"] == "baseline.changed")
        })
        .await;

    // ---------- 取消 ----------
    let cb = create(s, &c, 1.0, 0.9, "cancel").await;
    let cid = cb["batch_id"].as_str().unwrap().to_string();
    confirm(s, &c[0]).await;
    let (st, _) = act(s, CANCEL, &cid).await;
    assert_eq!(st, StatusCode::OK);
    let m = members(s, &cid, "").await;
    assert_eq!(m[0]["verdict"], "pass", "已记录的结论不变");
    assert_eq!(baseline(s, &c[0]).await["review_state"], "verified");
    assert_eq!(baseline(s, &c[1]).await["review_batch"], Value::Null);
    let again = create(s, &c[1..], 1.0, 0.9, "again").await;
    assert_eq!(again["member_count"], 2, "名额已释放");

    drop(events);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 结论表中 `batch_lifecycle_on_sqlite` 没有覆盖的两行（真实 SQLite）：clear → fixed（结果为 empty）；回退到内容
/// 不同于入批修订的修订 → fixed（结果为 verified）。结论只记录一次：之后同一成员上的提交 `batch_verdict` 为 null，
/// 计数与成员的结论不变。
#[tokio::test]
async fn clear_and_revert_verdicts_on_sqlite() {
    let mut server = fake_server().await;
    let d = drafts(&server, "verdicts", 3, 200).await;
    let s = &server;
    // d[1]：入批之前存一次草稿，入批修订（内容多一个词条）不同于自动填充的修订
    let auto = baseline(s, &d[1]).await["revision"].clone();
    edit(s, &d[1], "save_draft", "v_extra").await;
    let b = create(s, &d, 1.0, 0.5, "verdicts").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    assert_eq!(b["sampled_count"], 3);
    let r = commit(s, &d[0], json!({"action": "clear"})).await;
    assert_eq!(
        (&r["batch_verdict"], &r["baseline"]["review_state"]),
        (&json!("fixed"), &json!("empty")),
        "clear"
    );
    let r = commit(s, &d[1], json!({"action": "revert", "to_revision": auto})).await;
    assert_eq!(
        (&r["batch_verdict"], &r["baseline"]["review_state"]),
        (&json!("fixed"), &json!("verified")),
        "回退到不是入批的修订"
    );
    assert_eq!(confirm(s, &d[2]).await["batch_verdict"], "pass");
    // 只记录一次
    for a in &d[..2] {
        assert_eq!(confirm(s, a).await["batch_verdict"], Value::Null, "{a}");
    }
    assert_eq!(
        edit(s, &d[2], "verify", "v_more").await["batch_verdict"],
        Value::Null
    );
    let b = batch(s, &id).await;
    assert_eq!(b["verdicts"], json!({"pending": 0, "pass": 1, "fixed": 2}));
    let verdicts: Vec<(String, Value)> = members(s, &id, "")
        .await
        .iter()
        .map(|m| {
            (
                m["asset_id"].as_str().unwrap().to_string(),
                m["verdict"].clone(),
            )
        })
        .collect();
    let want: Vec<(String, Value)> = [(&d[0], "fixed"), (&d[1], "fixed"), (&d[2], "pass")]
        .into_iter()
        .map(|(a, v)| (a.clone(), json!(v)))
        .collect();
    let mut got = verdicts;
    got.sort_by(|a, b| a.0.cmp(&b.0));
    assert_eq!(got, want);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 事后缺陷的阈值（真实 SQLite；`batch_lifecycle_on_sqlite` 覆盖了「至少 3 个」）：缺陷数已有 3 个、但缺陷率不超过
/// defect_threshold 时不开问题；超过时开 batch_defects。7 个升级成员、阈值 0.5：3 / 7 不开，4 / 7 开。
#[tokio::test]
async fn defect_threshold_on_sqlite() {
    let mut server = fake_server().await;
    let d = drafts(&server, "threshold", 8, 220).await;
    let s = &server;
    let (st, b) = s
        .post(
            BATCHES,
            BATCHES,
            json!({"title": "阈值", "selection": {"kind": "ids", "ids": &d},
                   "sample_rate": 0.1, "pass_threshold": 0.9, "defect_threshold": 0.5,
                   "sample_seed": "threshold"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let id = b["batch_id"].as_str().unwrap().to_string();
    assert_eq!(
        (&b["sampled_count"], &b["defect_threshold"]),
        (&json!(1), &json!(0.5))
    );
    let (sampled, unsampled) = split(s, &id).await;
    confirm(s, &sampled[0]).await;
    let (st, b) = act(s, DECIDE, &id).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("passed")));
    let job = s.wait_job(b["job_id"].as_str().unwrap()).await;
    assert_eq!(job["result"]["changed"], 7, "{job}");
    for (i, a) in unsampled[..3].iter().enumerate() {
        edit(s, a, "verify", &format!("defect_{i}")).await;
    }
    let b = batch(s, &id).await;
    assert_eq!(
        (&b["defects"], &b["issue_id"]),
        (&json!(3), &Value::Null),
        "3 / 7 ≤ 0.5"
    );
    assert!(issues_of(s, "batch_defects").await.is_empty());
    edit(s, &unsampled[3], "save_draft", "defect_3").await;
    let b = batch(s, &id).await;
    let defects = issues_of(s, "batch_defects").await;
    assert_eq!(defects.len(), 1, "4 / 7 > 0.5");
    assert_eq!(
        (
            &b["defects"],
            &b["issue_id"],
            &defects[0]["status"],
            &defects[0]["defect_threshold"]
        ),
        (
            &json!(4),
            &defects[0]["issue_id"],
            &json!("open"),
            &json!(0.5)
        )
    );
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// pending_proposals 在批次升级与撤销这两个触发点（真实 SQLite + FakeModels；其余触发点见 contract_issues）：rating
/// 只进入提议时，自动填充的草稿带一条待审提议（草稿不开问题）；升为 sampled 后每个这样的成员开一个
/// pending_proposals 问题（`issue_count` 为 1、`has_issues`），撤销回到 draft 后自动解决（resolved_by system）。
#[tokio::test]
async fn pending_proposals_follow_promotion_and_revoke_on_sqlite() {
    let mut server = fake_server().await;
    let s = &server;
    let (st, body) = s
        .json(
            Method::PATCH,
            "/api/settings",
            "/api/settings",
            Some(json!({"autofill": {"rating": null}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{body}");
    for i in 0..4u8 {
        write(
            &s.import_root.join(format!("pp/{i:02}.png")),
            &png(30 + u32::from(i), 16, 240 + i),
        );
    }
    let job = s.import_dir(&s.import_root.join("pp")).await;
    assert_eq!(job["result"]["added"], 4, "{job}");
    let mut d: Vec<String> = s
        .assets(json!({}))
        .await
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect();
    d.sort();
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": &d},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": descrit_app::testing::TEST_MODEL}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        (&job["result"]["auto_filled"], &job["result"]["proposed"]),
        (&json!(4), &json!(4)),
        "{job}"
    );
    let open_for = async |asset: &str| -> Vec<Value> {
        issues_of(s, "pending_proposals")
            .await
            .into_iter()
            .filter(|i| i["asset"]["asset_id"] == asset)
            .collect()
    };
    for a in &d {
        assert_eq!(baseline(s, a).await["review_state"], "draft");
        assert!(open_for(a).await.is_empty(), "草稿不开问题");
    }
    let b = create(s, &d, 0.25, 0.5, "pp").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    let (sampled, unsampled) = split(s, &id).await;
    // 抽中的成员只确认内容（提议仍待审）：verified，开问题；与升级无关
    confirm(s, &sampled[0]).await;
    let (st, b) = act(s, DECIDE, &id).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("passed")));
    s.wait_job(b["job_id"].as_str().unwrap()).await;
    for a in &unsampled {
        let issues = open_for(a).await;
        assert_eq!(issues.len(), 1, "{a}");
        assert_eq!(
            (&issues[0]["status"], &issues[0]["asset"]["review_state"]),
            (&json!("open"), &json!("sampled"))
        );
        let (_, summary) = s
            .get("/api/assets/{asset_id}", &format!("/api/assets/{a}"))
            .await;
        assert_eq!(summary["issue_count"], 1, "{summary}");
    }
    assert_eq!(
        query_total(s, json!({"has_issues": true, "review_states": ["sampled"]})).await,
        unsampled.len() as u64
    );
    let (st, b) = act(s, REVOKE, &id).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("revoked")));
    s.wait_job(b["job_id"].as_str().unwrap()).await;
    for a in &unsampled {
        assert_eq!(baseline(s, a).await["review_state"], "draft");
        let issues = open_for(a).await;
        assert_eq!(
            (
                issues.len(),
                &issues[0]["status"],
                &issues[0]["resolved_by"]
            ),
            (1, &json!("resolved"), &json!("system")),
            "{a}"
        );
    }
    assert_eq!(
        query_total(s, json!({"has_issues": true})).await,
        1,
        "只剩抽中的 verified 成员"
    );
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 决定时冻结（真实 SQLite）：决定之后成员进出回收站，详情与列表中的 verdicts、excluded 与 pass_rate 不变、不推送
/// 批次事件；promotion、still_sampled 与 defects 照常变化。
#[tokio::test]
async fn decided_batches_freeze_on_sqlite() {
    let mut server = fake_server().await;
    let d = drafts(&server, "freeze", 6, 200).await;
    let s = &server;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    let b = create(s, &d, 0.5, 0.5, "freeze").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    let (sampled, unsampled) = split(s, &id).await;
    assert_eq!(sampled.len(), 3);
    confirm(s, &sampled[0]).await;
    confirm(s, &sampled[1]).await;
    // 第三个抽中的成员进回收站：excluded = 1，S = 2，2 / 2 ≥ 0.5 → 通过
    move_assets(s, "trash", &[&sampled[2]]).await;
    let (st, b) = act(s, DECIDE, &id).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("passed")));
    s.wait_job(b["job_id"].as_str().unwrap()).await;
    let frozen = |b: &Value| {
        (
            b["verdicts"].clone(),
            b["excluded"].clone(),
            b["pass_rate"].clone(),
        )
    };
    let at_decision = (
        json!({"pending": 1, "pass": 2, "fixed": 0}),
        json!(1),
        json!(1.0),
    );
    assert_eq!(frozen(&batch(s, &id).await), at_decision);
    drain(&mut events).await;
    // 恢复（按当前数据 excluded 为 0、合格率为 2 / 3）：展示的值不变，不推送批次事件
    move_assets(s, "restore", &[&sampled[2]]).await;
    let mut got = events
        .collect_until(|e| e.iter().any(|x| x["type"] == "library.changed"))
        .await;
    while let Some(e) = events.next(QUIET).await {
        got.push(e);
    }
    assert!(!batches_changed(&id)(&got), "{got:?}");
    let detail = batch(s, &id).await;
    assert_eq!(frozen(&detail), at_decision);
    let (st, page) = s.get(BATCHES, &format!("{BATCHES}?status=passed")).await;
    assert_eq!(st, StatusCode::OK, "{page}");
    let listed = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|b| b["batch_id"] == id.as_str())
        .unwrap()
        .clone();
    assert_eq!(frozen(&listed), at_decision, "列表同样");
    assert_eq!(confirm(s, &sampled[2]).await["batch_verdict"], Value::Null);
    assert_eq!(frozen(&batch(s, &id).await), at_decision);
    // 升级、事后缺陷与 still_sampled 照常变化
    let n = unsampled.len() as u64;
    assert_eq!(
        (
            &detail["promotion"]["promoted"],
            &detail["promotion"]["still_sampled"],
            &detail["defects"]
        ),
        (&json!(n), &json!(n), &json!(0))
    );
    edit(s, &unsampled[0], "verify", "defect").await;
    let b = batch(s, &id).await;
    assert_eq!(
        (
            &b["promotion"]["promoted"],
            &b["promotion"]["still_sampled"],
            &b["defects"]
        ),
        (&json!(n), &json!(n - 1), &json!(1))
    );
    assert_eq!(frozen(&b), at_decision);
    drop(events);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 升级资格的「不是其它 open 批次的成员」（真实 SQLite）：决定为 passed 之后、升级任务运行之前（cpu 槽位为 0，
/// 任务停在 queued），一个未抽中的成员加入新的 open 批次；任务运行时跳过它（promotion.skipped 与结果的 skipped），
/// 它保持 draft、没有 batch_pass 修订，在新批次中照常记录结论。
#[tokio::test]
async fn promotion_skips_members_of_another_open_batch_on_sqlite() {
    let mut server = fake_server().await;
    let d = drafts(&server, "other", 5, 220).await;
    let s = &server;
    let b = create(s, &d, 0.2, 0.5, "other").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    let (sampled, unsampled) = split(s, &id).await;
    assert_eq!((sampled.len(), unsampled.len()), (1, 4));
    confirm(s, &sampled[0]).await;
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let s = &server;
    let (st, b) = act(s, DECIDE, &id).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("passed")));
    let promote = b["job_id"].as_str().unwrap().to_string();
    let joined = unsampled[1].clone();
    let entry = baseline(s, &joined).await["revision"].clone();
    let other = create(s, std::slice::from_ref(&joined), 1.0, 0.5, "joined").await;
    let oid = other["batch_id"].as_str().unwrap().to_string();
    assert_eq!(
        baseline(s, &joined).await["review_batch"]["batch_id"],
        json!(oid)
    );
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let s = &server;
    let job = s.wait_job(&promote).await;
    assert_eq!(
        job["result"],
        json!({"kind": "review_promote", "changed": 3, "skipped": 1})
    );
    let b = batch(s, &id).await;
    assert_eq!(
        b["promotion"],
        json!({"promoted": 3, "skipped": 1, "revoked": 0, "still_sampled": 3})
    );
    let m = members(s, &id, "sampled=false").await;
    for x in &m {
        let want = if x["asset_id"] == joined.as_str() {
            "skipped"
        } else {
            "promoted"
        };
        assert_eq!(x["promotion"], want, "{x}");
    }
    let now = baseline(s, &joined).await;
    assert_eq!(
        (&now["review_state"], &now["revision"]),
        (&json!("draft"), &entry),
        "没有升级，也没有新修订"
    );
    assert!(
        revisions(s, &joined)
            .await
            .iter()
            .all(|r| r["action"] != "batch_pass")
    );
    assert_eq!(confirm(s, &joined).await["batch_verdict"], "pass");
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

async fn cancel_job(s: &TestServer, job: &str) -> (StatusCode, Value) {
    let path = format!("/api/jobs/{job}/cancel");
    s.json(Method::POST, "/api/jobs/{job_id}/cancel", &path, None)
        .await
}

/// review_promote 与 review_revoke 不能取消（契约 `cancelJob`）：排队时 409 `conflict`，任务不变、
/// 之后照常完成；已结束的同样 409。
#[tokio::test]
async fn review_batch_jobs_cannot_be_cancelled() {
    let mut server = fake_server().await;
    let d = drafts(&server, "nocancel", 4, 230).await;
    let s = &server;
    let b = create(s, &d, 0.25, 0.5, "nocancel").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    let (sampled, _) = split(s, &id).await;
    confirm(s, &sampled[0]).await;
    for (template, kind) in [(DECIDE, "review_promote"), (REVOKE, "review_revoke")] {
        server.set_cpu_slots(0);
        server.restart_with(|_| {}).await;
        let s = &server;
        let (st, b) = act(s, template, &id).await;
        assert_eq!(st, StatusCode::OK, "{b}");
        let job = b["job_id"].as_str().unwrap().to_string();
        let (st, e) = cancel_job(s, &job).await;
        assert_eq!(
            (st, e["error"]["code"].as_str()),
            (StatusCode::CONFLICT, Some("conflict")),
            "{kind}: {e}"
        );
        let (st, j) = s
            .get("/api/jobs/{job_id}", &format!("/api/jobs/{job}"))
            .await;
        assert_eq!(st, StatusCode::OK);
        assert_eq!((&j["kind"], &j["status"]), (&json!(kind), &json!("queued")));
        server.set_cpu_slots(TestServer::default_cpu_slots());
        server.restart_with(|_| {}).await;
        let s = &server;
        let j = s.wait_job(&job).await;
        assert_eq!(j["status"], "done", "{j}");
        assert_eq!(j["result"]["changed"], 3, "{kind}: {j}");
        let (st, e) = cancel_job(s, &job).await;
        assert_eq!(
            (st, e["error"]["code"].as_str()),
            (StatusCode::CONFLICT, Some("conflict"))
        );
    }
    assert_eq!(batch(&server, &id).await["status"], "revoked");
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 清空回收站之后再导入同一个文件（同一个 asset_id）、自动填充回同一个修订：
async fn purge_and_reimport(s: &TestServer, dir: &str, asset: &String) {
    move_assets(s, "trash", &[asset]).await;
    let (st, job) = s
        .post("/api/trash/empty", "/api/trash/empty", json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    // 同一目录再导入一次：其余文件已在库中，只有被清除的那个重新加入
    let job = s.import_dir(&s.import_root.join(dir)).await;
    assert_eq!(job["result"]["added"], 1, "{job}");
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [asset]},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": descrit_app::testing::TEST_MODEL}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    s.wait_job(job["job_id"].as_str().unwrap()).await;
}

/// 被清除的资源的成员行脱离资源：再导入同一个文件得到同一个 asset_id，旧的成员行不能接到新资源上。
/// - 抽中、pending 的成员：再导入后不在 open 批次中（可以加入新批次），verify 不在旧批次上记录结论，旧批次的
///   excluded 仍为 1，重启时启动检查通过；
/// - 未抽中的成员：再导入并自动填充回入批修订后，批次通过时不被升级（skipped），仍是草稿、没有 batch_pass 修订。
#[tokio::test]
async fn purged_members_stay_detached_after_reimport_on_sqlite() {
    let mut server = fake_server().await;
    let s = &server;

    // ---------- 抽中、pending 的成员 ----------
    let d = drafts(s, "purge_sampled", 3, 240).await;
    let b = create(s, &d, 1.0, 0.5, "purge-sampled").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    let entry = baseline(s, &d[0]).await["revision"].clone();
    purge_and_reimport(s, "purge_sampled", &d[0]).await;
    purge_and_reimport(s, "purge_sampled", &d[1]).await;
    for a in &d[..2] {
        let now = baseline(s, a).await;
        assert_eq!(
            (&now["revision"], &now["review_state"], &now["review_batch"]),
            (&entry, &json!("draft"), &Value::Null),
            "新资源不是旧批次的成员"
        );
    }
    let b = batch(s, &id).await;
    assert_eq!(
        (
            &b["excluded"],
            &b["verdicts"]["pending"],
            &b["member_count"]
        ),
        (&json!(2), &json!(3), &json!(3))
    );
    // verify 不在旧批次上记录结论
    assert_eq!(confirm(s, &d[0]).await["batch_verdict"], Value::Null);
    let b = batch(s, &id).await;
    assert_eq!(
        (&b["excluded"], &b["verdicts"]),
        (&json!(2), &json!({"pending": 3, "pass": 0, "fixed": 0})),
        "旧批次没有记录结论"
    );
    assert_eq!(
        query_total(s, json!({"review_batch": {"batch_id": id}})).await,
        1,
        "资源列表的批次筛选不含再导入的资源"
    );
    let m = members(s, &id, "").await;
    assert_eq!(m.len(), 3);
    for gone in m.iter().filter(|x| x["asset_id"] != d[2].as_str()) {
        assert_eq!(
            (&gone["title"], &gone["verdict"], &gone["purged"]),
            (&json!(""), &json!("pending"), &json!(true)),
            "成员列表仍列出它（purged，标题为空，与被清除时相同）"
        );
    }
    assert!(
        m.iter()
            .filter(|x| x["asset_id"] == d[2].as_str())
            .all(|x| x["purged"] == false),
        "没有被清除的成员 purged 为 false"
    );
    // 再导入的资源可以加入另一个 open 批次（旧的 open 批次仍在），结论记在新批次上
    let (st, p) = s
        .post(
            PREVIEW,
            PREVIEW,
            json!({"selection": {"kind": "ids", "ids": [&d[1]]}, "sample_rate": 1.0}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["eligible"], 1, "{p}");
    let other = create(s, std::slice::from_ref(&d[1]), 1.0, 0.5, "purge-other").await;
    let oid = other["batch_id"].as_str().unwrap().to_string();
    assert_eq!(
        baseline(s, &d[1]).await["review_batch"]["batch_id"],
        json!(oid)
    );
    assert_eq!(
        edit(s, &d[1], "verify", "x").await["batch_verdict"],
        "fixed"
    );
    assert_eq!(
        batch(s, &oid).await["verdicts"],
        json!({"pending": 0, "pass": 0, "fixed": 1})
    );
    let b = batch(s, &id).await;
    assert_eq!(
        (&b["excluded"], &b["verdicts"]),
        (&json!(2), &json!({"pending": 3, "pass": 0, "fixed": 0}))
    );
    // 重启：启动检查核对 excluded 与 open 成员关系
    server.restart_with(|_| {}).await;
    let s = &server;
    assert_eq!(batch(s, &id).await["excluded"], 2);

    // ---------- 未抽中的成员 ----------
    let d = drafts(s, "purge_unsampled", 4, 250).await;
    let b = create(s, &d, 0.25, 0.5, "purge-unsampled").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    let (sampled, unsampled) = split(s, &id).await;
    assert_eq!((sampled.len(), unsampled.len()), (1, 3));
    let gone = unsampled[0].clone();
    let entry = baseline(s, &gone).await["revision"].clone();
    purge_and_reimport(s, "purge_unsampled", &gone).await;
    assert_eq!(
        baseline(s, &gone).await["revision"],
        entry,
        "自动填充回入批修订"
    );
    confirm(s, &sampled[0]).await;
    let (st, b) = act(s, DECIDE, &id).await;
    assert_eq!((st, &b["status"]), (StatusCode::OK, &json!("passed")));
    let job = s.wait_job(b["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "review_promote", "changed": 2, "skipped": 1})
    );
    let b = batch(s, &id).await;
    assert_eq!(
        b["promotion"],
        json!({"promoted": 2, "skipped": 1, "revoked": 0, "still_sampled": 2})
    );
    let m = members(s, &id, "sampled=false").await;
    let x = m.iter().find(|x| x["asset_id"] == gone.as_str()).unwrap();
    assert_eq!(
        (&x["promotion"], &x["purged"], &x["title"]),
        (&json!("skipped"), &json!(true), &json!(""))
    );
    let now = baseline(s, &gone).await;
    assert_eq!(
        (&now["review_state"], &now["revision"], &now["review_batch"]),
        (&json!("draft"), &entry, &Value::Null),
        "没有被它从未加入的批次升级"
    );
    assert!(
        revisions(s, &gone)
            .await
            .iter()
            .all(|r| r["action"] != "batch_pass")
    );
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
    server.restart_with(|_| {}).await;
    server.stop().await;
}

/// 通过 `descrit-server dev-seed` 写入合成资源（草稿约 40%）。
fn dev_seed(data_dir: &std::path::Path, count: u64) {
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_descrit-server"))
        .env_remove("DESCRIT_TOKEN")
        .arg("--data-dir")
        .arg(data_dir)
        .args(["dev-seed", "--count", &count.to_string(), "--baselines"])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 在服务停止时用 Runtime 执行任务的前几步（真实的代码路径），然后丢弃：任务停在 running、部分成员已处理，
/// 与进程在任务中途退出相同。
fn run_partially(data_dir: &std::path::Path, job: &str, steps: usize) {
    let rt = descrit_runtime::Runtime::open(data_dir, &[]).unwrap();
    let id = descrit_domain::JobId::parse(job).unwrap();
    assert_eq!(
        rt.app
            .claim_next_job(&[descrit_domain::ResourceClass::Cpu])
            .unwrap(),
        Some(id)
    );
    for _ in 0..steps {
        assert!(matches!(
            rt.app.run_job_step(id).unwrap(),
            descrit_app::Step::Continue(_)
        ));
    }
}

/// 升级与撤销任务中途退出（停在 running、已处理一步 500 个成员）后重启续跑：每个成员只有一条 batch_pass /
/// batch_revoke 修订，结果计数与成员一致。
#[tokio::test]
async fn batch_jobs_resume_after_restart_without_duplicate_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    dev_seed(&data_dir, 2_000);
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data_dir.clone()),
        ..Options::default()
    })
    .await;
    let s = &server;
    let (st, b) = s
        .post(
            BATCHES,
            BATCHES,
            json!({"title": "restart", "selection": {"kind": "filter", "filter": {"review_states": ["draft"]}},
                   "sample_rate": 0.001, "pass_threshold": 0.9, "sample_seed": "restart"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let id = b["batch_id"].as_str().unwrap().to_string();
    let members_total = b["member_count"].as_u64().unwrap();
    assert!(members_total > 600, "两步之后还有剩余：{members_total}");
    let (sampled, unsampled) = split(s, &id).await;
    for a in &sampled {
        confirm(s, a).await;
    }
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let (st, b) = act(&server, DECIDE, &id).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let promote = b["job_id"].as_str().unwrap().to_string();
    server.stop().await;
    run_partially(&data_dir, &promote, 2); // 生成任务项 + 500 个成员
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let job = server.wait_job(&promote).await;
    assert_eq!(job["status"], "done", "{job}");
    let changed = job["result"]["changed"].as_u64().unwrap();
    assert_eq!(
        changed + job["result"]["skipped"].as_u64().unwrap(),
        unsampled.len() as u64
    );
    assert_eq!(batch(&server, &id).await["promotion"]["promoted"], changed);

    // 撤销任务同样
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let (st, b) = act(&server, REVOKE, &id).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let revoke = b["job_id"].as_str().unwrap().to_string();
    server.stop().await;
    run_partially(&data_dir, &revoke, 2);
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let job = server.wait_job(&revoke).await;
    assert_eq!(
        job["result"],
        json!({"kind": "review_revoke", "changed": changed, "skipped": 0})
    );
    server.stop().await;

    let db = rusqlite::Connection::open(data_dir.join("descrit.sqlite")).unwrap();
    let n = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    for action in ["batch_pass", "batch_revoke"] {
        assert_eq!(
            n(&format!(
                "SELECT COUNT(*) FROM (SELECT asset_id FROM baseline_revisions WHERE action = '{action}'
                   GROUP BY asset_id HAVING COUNT(*) > 1)"
            )),
            0,
            "{action}：每个成员至多一条"
        );
        assert_eq!(
            n(&format!(
                "SELECT COUNT(*) FROM baseline_revisions WHERE action = '{action}'"
            )),
            changed as i64
        );
    }
    drop(db);
    assert_counts_consistent(&data_dir);
}

/// 升级期间的事后缺陷按当时的 promoted 判断，升级任务完成时按最终的 promoted 重新判断 batch_defects。
/// 第一步（500 个成员）之后改 3 个：3 / 500 > 0.005 打开问题；任务完成后 3 / 全部 ≤ 0.005，问题自动解决（system）。
/// 事件在 app 的同名测试中核对（这里任务在重启时就开始执行，来不及先连上事件）。
#[tokio::test]
async fn batch_defects_are_rechecked_when_the_promotion_completes_on_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    dev_seed(&data_dir, 3_000);
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data_dir.clone()),
        ..Options::default()
    })
    .await;
    let s = &server;
    let (st, b) = s
        .post(
            BATCHES,
            BATCHES,
            json!({"title": "defects", "selection": {"kind": "filter", "filter": {"review_states": ["draft"]}},
                   "sample_rate": 0.001, "pass_threshold": 0.5, "defect_threshold": 0.005,
                   "sample_seed": "defects"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let id = b["batch_id"].as_str().unwrap().to_string();
    assert!(b["member_count"].as_u64().unwrap() > 1_000, "{b}");
    let (sampled, _) = split(s, &id).await;
    for a in &sampled {
        confirm(s, a).await;
    }
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let (st, b) = act(&server, DECIDE, &id).await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let promote = b["job_id"].as_str().unwrap().to_string();
    server.stop().await;
    run_partially(&data_dir, &promote, 2); // 生成任务项 + 500 个成员
    server.restart_with(|_| {}).await; // cpu 槽仍为 0：任务停在 queued
    let s = &server;
    let promoted: Vec<String> = members(s, &id, "sampled=false")
        .await
        .into_iter()
        .filter(|m| m["promotion"] == "promoted")
        .map(|m| m["asset_id"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(promoted.len(), 500);
    for a in &promoted[..3] {
        edit(s, a, "verify", "defect").await;
    }
    let b = batch(s, &id).await;
    assert_eq!(
        (&b["defects"], &b["promotion"]["promoted"]),
        (&json!(3), &json!(500))
    );
    let open = issues_of(s, "batch_defects").await;
    assert_eq!(open.len(), 1);
    assert_eq!(open[0]["status"], "open", "3 / 500 > 0.005");
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let s = &server;
    let job = s.wait_job(&promote).await;
    assert_eq!(job["status"], "done", "{job}");
    let b = batch(s, &id).await;
    let all = b["promotion"]["promoted"].as_u64().unwrap();
    assert!(all > 1_000, "{b}");
    let resolved = issues_of(s, "batch_defects").await;
    assert_eq!(
        (&resolved[0]["status"], &resolved[0]["resolved_by"]),
        (&json!("resolved"), &json!("system")),
        "3 / {all} ≤ 0.005"
    );
    assert!(b["issue_id"].is_null(), "{b}");
    server.stop().await;
    assert_counts_consistent(&data_dir);
}
