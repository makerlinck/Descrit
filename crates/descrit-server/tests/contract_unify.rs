//! M2b 契约测试：「统一资源库中的词条记录」的两个接口，契约声明的全部状态码都被请求到，响应体按契约
//! schema 校验（401 由 contract.rs 的 `every_protected_operation_requires_auth` 覆盖），`term_unify` 任务的 Job、
//! `TermUnifyResult` 与任务项；以及真实 SQLite 上的场景：预览的计数、各状态的改写（状态与
//! protected 不变、action term_unify、重复去重、条目同样处理）、deprecate_others、不算事后缺陷、open 批次成员的
//! 入批修订更新（之后仍能升级、仍记 pass）、同组并发 409、中途重启续跑不重复修订；事件：提交时
//! terms.changed，改写按批推送 baseline / assets / review_batches.changed，升级 / 撤销 / 统一任务同一任务至多
//! 每个间隔一条。

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use common::*;
use descrit_app::testing::FakeModels;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const TERMS: &str = "/api/terms";
const TERM: &str = "/api/terms/{term_id}";
const EQ: &str = "/api/equivalences";
const PREVIEW: &str = "/api/equivalences/{group_id}/unify/preview";
const UNIFY: &str = "/api/equivalences/{group_id}/unify";
const BATCHES: &str = "/api/review-batches";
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

fn path(template: &str, group: &str) -> String {
    template.replace("{group_id}", group)
}

/// 导入 `n` 张新图片（20+i × 16 像素），返回它们的 asset_id（按文件名的顺序）。
async fn import(s: &TestServer, dir: &str, n: u8, seed: u8) -> Vec<String> {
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
    let before: BTreeSet<String> = all(s.assets(json!({"status": "active"})).await)
        .union(&all(s.assets(json!({"status": "trashed"})).await))
        .cloned()
        .collect();
    let job = s.import_dir(&s.import_root.join(dir)).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut new: Vec<(String, String)> = s
        .assets(json!({"status": "active"}))
        .await
        .into_iter()
        .filter(|a| !before.contains(a["asset_id"].as_str().unwrap()))
        .map(|a| {
            (
                a["title"].as_str().unwrap().to_string(),
                a["asset_id"].as_str().unwrap().to_string(),
            )
        })
        .collect();
    new.sort();
    assert_eq!(new.len(), usize::from(n));
    new.into_iter().map(|(_, id)| id).collect()
}

/// 资源经标注任务自动填充为（未保护的）草稿，tags 含 long_hair。
async fn annotate(s: &TestServer, ids: &[String]) {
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
    assert_eq!(job["status"], "done", "{job}");
    for id in ids {
        let b = baseline(s, id).await;
        assert_eq!(b["review_state"], "draft");
        assert!(
            b["content"]["tags"]
                .as_array()
                .unwrap()
                .contains(&json!("long_hair"))
        );
    }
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

fn content(tags: &[&str], items: Value) -> Value {
    json!({"tags": tags, "nl": null, "nl_links": [], "rating": null, "items": items})
}

async fn confirm(s: &TestServer, asset: &str) -> Value {
    let c = baseline(s, asset).await["content"].clone();
    commit(s, asset, json!({"action": "verify", "content": c})).await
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

async fn create_term(s: &TestServer, name: &str) -> u64 {
    let (st, t) = s
        .post(
            TERMS,
            TERMS,
            json!({"name": name, "category": "general", "allow_near_duplicate": true}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    t["term_id"].as_u64().unwrap()
}

async fn term_named(s: &TestServer, name: &str) -> Value {
    let (st, page) = s
        .get(
            TERMS,
            &format!("{TERMS}?q={name}&include_deprecated=true&limit=50"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    let id = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["name"] == name)
        .unwrap_or_else(|| panic!("{name}: {page}"))["term_id"]
        .as_u64()
        .unwrap();
    get_term(s, id).await
}

async fn get_term(s: &TestServer, id: u64) -> Value {
    let (st, t) = s.get(TERM, &format!("{TERMS}/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{t}");
    t
}

fn lib(id: u64) -> Value {
    json!({"kind": "library", "term_id": id})
}

/// 把 `members` 记录为同一个等价组，返回 group_id。
async fn group(s: &TestServer, members: &[u64]) -> String {
    let mut g = Value::Null;
    for m in &members[1..] {
        let (st, body) = s
            .post(EQ, EQ, json!({"a": lib(members[0]), "b": lib(*m)}))
            .await;
        assert_eq!(st, StatusCode::OK, "{body}");
        g = body["group_id"].clone();
    }
    g.as_str().unwrap().to_string()
}

async fn preview(s: &TestServer, group: &str, rep: u64) -> Value {
    let (st, p) = s
        .post(
            PREVIEW,
            &path(PREVIEW, group),
            json!({"representative": rep}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    p
}

async fn unify(s: &TestServer, group: &str, body: Value) -> (StatusCode, Value) {
    s.post(UNIFY, &path(UNIFY, group), body).await
}

fn rewrite_of<'a>(p: &'a Value, name: &str) -> &'a Value {
    p["rewrites"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["term"]["name"] == name)
        .unwrap_or_else(|| panic!("{name}: {p}"))
}

fn counts(r: &Value) -> [u64; 6] {
    [
        "total", "trashed", "draft", "derived", "sampled", "verified",
    ]
    .map(|k| r[k].as_u64().unwrap())
}

async fn create_batch(s: &TestServer, ids: &[String], rate: f64, seed: &str) -> Value {
    let (st, b) = s
        .post(
            BATCHES,
            BATCHES,
            json!({"title": "统一批次", "selection": {"kind": "ids", "ids": ids},
                   "sample_rate": rate, "pass_threshold": 0.5, "sample_seed": seed}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    b
}

async fn batch(s: &TestServer, id: &str) -> Value {
    let (st, b) = s
        .get("/api/review-batches/{batch_id}", &format!("{BATCHES}/{id}"))
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

async fn decide(s: &TestServer, id: &str) -> Value {
    let p = format!("{BATCHES}/{id}/decide");
    let (st, b) = s
        .json(
            Method::POST,
            "/api/review-batches/{batch_id}/decide",
            &p,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    b
}

/// 批次的成员（抽中、未抽中，各自按 asset_id）。
async fn split(s: &TestServer, id: &str) -> (Vec<String>, Vec<String>) {
    let mut out = (Vec::new(), Vec::new());
    for (sampled, dst) in [(true, &mut out.0), (false, &mut out.1)] {
        let (st, page) = s
            .get(
                "/api/review-batches/{batch_id}/members",
                &format!("{BATCHES}/{id}/members?sampled={sampled}&limit=1000"),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{page}");
        dst.extend(
            page["items"]
                .as_array()
                .unwrap()
                .iter()
                .map(|m| m["asset_id"].as_str().unwrap().to_string()),
        );
    }
    out
}

async fn members(s: &TestServer, id: &str) -> Vec<Value> {
    let (st, page) = s
        .get(
            "/api/review-batches/{batch_id}/members",
            &format!("{BATCHES}/{id}/members?limit=1000"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    page["items"].as_array().unwrap().clone()
}

async fn move_assets(s: &TestServer, op: &str, ids: &[&String]) {
    let p = format!("/api/assets/{op}");
    let (st, r) = s
        .post(&p, &p, json!({"selection": {"kind": "ids", "ids": ids}}))
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

async fn drain(events: &mut Events) {
    while events.next(QUIET).await.is_some() {}
}

/// 两个接口的每个状态码：预览 200 / 400（representative 不是组中的资源库词条、不是正整数、多余的字段）/ 404
/// （组不存在、ID 不合法）；提交 202（Job：kind term_unify、subject 为代表词条的名称，结束后 TermUnifyResult 与
/// 任务项）/ 400 / 404 / 409（组中没有其它资源库词条、同一组已有排队的统一任务）；提交时 deprecate_others 推送
/// terms.changed。
#[tokio::test]
async fn unify_every_status() {
    let mut server = fake_server().await;
    let a = import(&server, "contract", 3, 0).await;
    let s = &server;
    let rep = create_term(s, "u_rep").await;
    let other = create_term(s, "u_other").await;
    let outsider = create_term(s, "u_outsider").await;
    for id in &a[..2] {
        commit(
            s,
            id,
            json!({"action": "verify", "content": content(&["u_other", "x"], json!([]))}),
        )
        .await;
    }
    let g = group(s, &[rep, other]).await;

    // 预览
    let p = preview(s, &g, rep).await;
    assert_eq!(p["representative"]["name"], "u_rep");
    assert_eq!(p["group"]["group_id"], json!(g));
    assert_eq!(counts(rewrite_of(&p, "u_other")), [2, 0, 0, 0, 0, 2]);
    assert_eq!(
        (&p["total"], &p["open_batch_members"]),
        (&json!(2), &json!(0))
    );
    let p = preview(s, &g, other).await;
    assert_eq!(counts(rewrite_of(&p, "u_rep")), [0; 6], "反过来统一");
    for body in [
        json!({"representative": outsider}),
        json!({"representative": 0}),
        json!({"representative": rep, "extra": 1}),
        json!({}),
    ] {
        let (st, e) = s.post(PREVIEW, &path(PREVIEW, &g), body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {e}");
        let (st, e) = unify(s, &g, body.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body}: {e}");
    }
    for bad in [MISSING_ULID, "not-a-ulid"] {
        let (st, _) = s
            .post(PREVIEW, &path(PREVIEW, bad), json!({"representative": rep}))
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
        let (st, _) = unify(s, bad, json!({"representative": rep})).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
    }

    // 409：组中没有其它资源库词条（另一个成员是参考词条）
    let model = {
        let (_, models) = s.get("/api/models", "/api/models").await;
        models["items"][0]["reference_vocabulary_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let (_, refs) = s
        .get(
            "/api/reference-terms",
            &format!("/api/reference-terms?vocabulary_id={model}&q=solo&limit=5"),
        )
        .await;
    let solo_ref = refs["items"][0]["reference_term_id"].as_u64().unwrap();
    let lone = create_term(s, "u_lone").await;
    let (st, g_lone) = s
        .post(
            EQ,
            EQ,
            json!({"a": lib(lone), "b": {"kind": "reference", "reference_term_id": solo_ref}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{g_lone}");
    let (st, e) = unify(
        s,
        g_lone["group_id"].as_str().unwrap(),
        json!({"representative": lone}),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );

    // 202，同一组已有排队的统一任务时 409（cpu 槽位为 0，任务停在 queued）
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let s = &server;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    drain(&mut events).await;
    let (st, job) = unify(
        s,
        &g,
        json!({"representative": rep, "deprecate_others": true}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    assert_eq!(
        (&job["kind"], &job["subject"], &job["status"]),
        (&json!("term_unify"), &json!("u_rep"), &json!("queued"))
    );
    let got = events
        .collect_until(|e| {
            e.iter().any(|x| x["type"] == "terms.changed")
                && e.iter().any(|x| x["type"] == "job.updated")
        })
        .await;
    assert!(
        !got.iter().any(|x| x["type"] == "baseline.changed"),
        "提交时不改写"
    );
    assert_eq!(get_term(s, other).await["deprecated"], true);
    assert_eq!(
        get_term(s, other).await["replaced_by"]["term_id"],
        json!(rep)
    );
    let (st, e) = unify(s, &g, json!({"representative": other})).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict")),
        "同一组已有排队的统一任务"
    );
    drop(events);
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let s = &server;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "term_unify", "rewritten": 2, "skipped": 0})
    );
    assert_eq!(job["retryable"], false);
    let (st, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{}/items", job["job_id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{items}");
    let keys: BTreeSet<String> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            assert_eq!(i["status"], "done");
            assert_eq!(i["asset_id"], i["item_key"]);
            i["item_key"].as_str().unwrap().to_string()
        })
        .collect();
    assert_eq!(keys, a[..2].iter().cloned().collect());
    // 结束后可以再次统一（没有需要改写的基准）
    let (st, job) = unify(s, &g, json!({"representative": rep})).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "term_unify", "rewritten": 0, "skipped": 0})
    );
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 统一资源库中的词条记录（真实 SQLite）：预览的计数（按状态拆分、回收站单独计数、去重后的总数、open 批次的成员数）；统一
/// 任务改写未保护的草稿、protected 的草稿、verified、sampled 与回收站中的基准：状态与 protected 不变、action
/// term_unify、actor human、重复时保留靠前的位置、条目同样处理、tags_preview 随之更新；deprecate_others；被改写
/// 掉的词条留在词表与组中（usage 为 0）、unknown_terms 自动解决；不处理提议、不算事后缺陷；open 批次成员的入批修订
/// 更新，之后抽中的确认记 pass、未抽中的仍能升级；事件按批推送。
#[tokio::test]
async fn unify_rewrites_baselines_on_sqlite() {
    let server = fake_server().await;
    let s = &server;
    let d = import(s, "drafts", 6, 10).await;
    annotate(s, &d).await;
    // d[1..3] 经批次 B1 升为 sampled / verified；d[3..6] 在 open 批次 B2 中
    let b1 = create_batch(s, &d[1..3], 0.5, "b1").await;
    let b1 = b1["batch_id"].as_str().unwrap().to_string();
    let (s1, u1) = split(s, &b1).await;
    confirm(s, &s1[0]).await;
    let job = decide(s, &b1).await["job_id"].as_str().unwrap().to_string();
    s.wait_job(&job).await;
    assert_eq!(baseline(s, &u1[0]).await["review_state"], "sampled");
    let b2 = create_batch(s, &d[3..6], 0.3, "b2").await;
    let b2 = b2["batch_id"].as_str().unwrap().to_string();
    let (s2, u2) = split(s, &b2).await;
    assert_eq!((s2.len(), u2.len()), (1, 2));
    // protected 的草稿（lh 为提交时新建的 unknown 词条）、verified、回收站中的 verified
    let more = import(s, "more", 3, 50).await;
    let (p, v, t) = (&more[0], &more[1], &more[2]);
    let items = json!([
        {"id": "it_1", "label": "object", "text": "r", "content": null, "bbox": [-4, -4, 4, 4], "terms": ["x", "lh"]},
        {"id": "it_2", "label": "object", "text": "r", "content": null, "bbox": [-3, -3, 3, 3], "terms": ["hair_long"]}
    ]);
    let rep = create_term(s, "hair_long").await;
    commit(
        s,
        p,
        json!({"action": "save_draft", "content": content(&["lh", "x", "hair_long"], items)}),
    )
    .await;
    commit(s, v, json!({"action": "verify", "content": content(&["hair_long", "y", "long_hair", "lh"], json!([]))})).await;
    commit(
        s,
        t,
        json!({"action": "verify", "content": content(&["z", "lh"], json!([]))}),
    )
    .await;
    move_assets(s, "trash", &[t]).await;
    let lh = term_named(s, "lh").await;
    assert_eq!(lh["category"], "unknown");
    let lh = lh["term_id"].as_u64().unwrap();
    let long_hair = term_named(s, "long_hair").await["term_id"]
        .as_u64()
        .unwrap();
    let (_, issues) = s
        .get(
            "/api/issues",
            "/api/issues?kind=unknown_terms&status=open&limit=100",
        )
        .await;
    assert!(
        issues["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["term"]["term_id"] == json!(lh)),
        "{issues}"
    );
    let g = group(s, &[rep, long_hair, lh]).await;

    // 预览：回收站中的单独计数，其余按当前审核状态拆分
    let pv = preview(s, &g, rep).await;
    // long_hair：d[0] 草稿、d[1..3] 中一个 verified 一个 sampled、d[3..6] 草稿、v verified
    assert_eq!(counts(rewrite_of(&pv, "long_hair")), [7, 0, 4, 0, 1, 2]);
    // lh：p protected 的草稿、v verified、t 回收站
    assert_eq!(counts(rewrite_of(&pv, "lh")), [3, 1, 1, 0, 0, 1]);
    assert_eq!(
        (&pv["total"], &pv["open_batch_members"]),
        (&json!(9), &json!(3)),
        "v 同时含两个成员只计一次；d[3..6] 是 open 批次的成员"
    );
    assert_eq!(pv["rewrites"].as_array().unwrap().len(), 2);

    let all: Vec<&String> = d.iter().chain([p, v, t]).collect();
    let mut before = Vec::new();
    for a in &all {
        before.push(baseline(s, a).await);
    }
    let b1_before = batch(s, &b1).await;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    drain(&mut events).await;
    let (st, job) = unify(
        s,
        &g,
        json!({"representative": rep, "deprecate_others": true}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "term_unify", "rewritten": 9, "skipped": 0})
    );
    // 事件：提交时 terms.changed；改写按批推送 baseline / assets / review_batches.changed（B2 的入批修订）
    let got = events
        .collect_until(|e| {
            let revised: BTreeSet<&str> = e
                .iter()
                .filter(|x| x["type"] == "baseline.changed")
                .flat_map(|x| x["items"].as_array().unwrap())
                .map(|i| i["asset_id"].as_str().unwrap())
                .collect();
            revised.len() == 9
                && e.iter().any(|x| x["type"] == "terms.changed")
                && e.iter().any(|x| {
                    x["type"] == "review_batches.changed"
                        && x["batch_ids"].as_array().unwrap().contains(&json!(b2))
                })
        })
        .await;
    let changed: BTreeSet<&str> = got
        .iter()
        .filter(|x| x["type"] == "assets.changed")
        .flat_map(|x| x["asset_ids"].as_array().unwrap())
        .map(|a| a.as_str().unwrap())
        .collect();
    assert!(all.iter().all(|a| changed.contains(a.as_str())), "{got:?}");

    for (a, old) in all.iter().zip(&before) {
        let now = baseline(s, a).await;
        assert_eq!(
            now["revision"],
            old["revision"].as_u64().unwrap() + 1,
            "{a}"
        );
        for k in ["review_state", "protected"] {
            assert_eq!(now[k], old[k], "{a}: {k} 不变");
        }
        assert_eq!(
            now["review_batch"]["batch_id"], old["review_batch"]["batch_id"],
            "{a}"
        );
        let revs = revisions(s, a).await;
        assert_eq!(
            (
                &revs[0]["action"],
                &revs[0]["actor"],
                &revs[0]["review_state"],
                &revs[0]["protected"]
            ),
            (
                &json!("term_unify"),
                &json!("human"),
                &old["review_state"],
                &old["protected"]
            ),
            "{a}"
        );
        let tags = now["content"]["tags"].as_array().unwrap();
        assert!(tags.contains(&json!("hair_long")), "{a}");
        assert!(
            !tags.contains(&json!("long_hair")) && !tags.contains(&json!("lh")),
            "{a}"
        );
    }
    // 自动填充的草稿：被换掉的位置不变
    let old_tags = before[0]["content"]["tags"].as_array().unwrap();
    let pos = old_tags.iter().position(|t| t == "long_hair").unwrap();
    assert_eq!(
        baseline(s, &d[0]).await["content"]["tags"][pos],
        "hair_long"
    );
    // 重复时保留靠前的位置；条目的 terms 同样处理；tags_preview 随基准更新
    let pb = baseline(s, p).await;
    assert_eq!(pb["content"]["tags"], json!(["hair_long", "x"]));
    assert_eq!(
        pb["content"]["items"][0]["terms"],
        json!(["x", "hair_long"])
    );
    assert_eq!(pb["content"]["items"][1]["terms"], json!(["hair_long"]));
    assert_eq!(
        baseline(s, v).await["content"]["tags"],
        json!(["hair_long", "y"])
    );
    assert_eq!(
        baseline(s, t).await["content"]["tags"],
        json!(["z", "hair_long"])
    );
    let summary = s
        .assets(json!({}))
        .await
        .into_iter()
        .find(|x| x["asset_id"] == p.as_str())
        .unwrap();
    assert_eq!(summary["tags_preview"], json!(["hair_long", "x"]));
    // 被改写掉的词条留在词表与组中（usage 0），deprecate_others：已弃用、替代为代表词条
    for id in [long_hair, lh] {
        let term = get_term(s, id).await;
        assert_eq!(term["usage"], 0, "{term}");
        assert_eq!(term["deprecated"], true);
        assert_eq!(term["replaced_by"]["term_id"], json!(rep));
        assert_eq!(term["equivalence"]["group_id"], json!(g));
    }
    assert_eq!(get_term(s, rep).await["usage"], 9);
    let after = preview(s, &g, rep).await;
    assert_eq!(after["total"], 0);
    // unknown_terms 自动解决
    let (_, issues) = s
        .get(
            "/api/issues",
            "/api/issues?kind=unknown_terms&status=resolved&limit=100",
        )
        .await;
    assert!(
        issues["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["term"]["term_id"] == json!(lh) && i["resolved_by"] == "system"),
        "{issues}"
    );
    // 不算事后缺陷：B1 的 defects、still_sampled 不变
    let b1_after = batch(s, &b1).await;
    assert_eq!(b1_after["defects"], b1_before["defects"]);
    assert_eq!(b1_after["promotion"], b1_before["promotion"]);
    // open 批次 B2：入批修订随统一更新；抽中的确认统一后的内容记 pass，未抽中的仍能升级
    for m in members(s, &b2).await {
        let a = m["asset_id"].as_str().unwrap();
        assert_eq!(m["entry_revision"], baseline(s, a).await["revision"], "{a}");
    }
    assert_eq!(confirm(s, &s2[0]).await["batch_verdict"], "pass");
    let job = decide(s, &b2).await["job_id"].as_str().unwrap().to_string();
    let job = s.wait_job(&job).await;
    assert_eq!(
        job["result"],
        json!({"kind": "review_promote", "changed": 2, "skipped": 0})
    );
    for a in &u2 {
        assert_eq!(baseline(s, a).await["review_state"], "sampled");
    }
    drop(events);
    let mut server = server;
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 不带 deprecate_others（省略与显式 false）时，提交与任务都不改动任何词条的弃用与替代：组外以被改写成员为替代的
/// 词条照旧指向它（契约 `unifyTerms`：只有 deprecate_others 为 true 时才改为 representative），组中已弃用的成员
/// 保持原样；之后再用 SQL 核对全部词条。
#[tokio::test]
async fn without_deprecate_others_replacements_are_unchanged_on_sqlite() {
    let mut server = TestServer::start().await;
    let a = import(&server, "keep", 2, 0).await;
    let s = &server;
    let ids: Vec<u64> = {
        let mut v = Vec::new();
        for name in ["k_rep", "k_x", "k_y", "k_z", "k_w"] {
            v.push(create_term(s, name).await);
        }
        v
    };
    let [rep, x, y, z, w] = ids[..] else {
        unreachable!()
    };
    let deprecate = async |t: u64, by: u64| {
        let (st, body) = s
            .json(
                Method::PATCH,
                TERM,
                &format!("{TERMS}/{t}"),
                Some(json!({"deprecated": true, "replaced_by": by})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{body}");
    };
    deprecate(z, x).await; // 组外的 k_z 以组中的 k_x 为替代
    deprecate(y, w).await; // 组中的 k_y 已弃用，替代为组外的 k_w
    for (id, tags) in [
        (&a[0], ["k_x", "k_y", "k_other"]),
        (&a[1], ["k_y", "k_rep", "k_other"]),
    ] {
        commit(
            s,
            id,
            json!({"action": "verify", "content": content(&tags, json!([]))}),
        )
        .await;
    }
    let g = group(s, &[rep, x, y]).await;
    let other = term_named(s, "k_other").await["term_id"].as_u64().unwrap();
    let all = [rep, x, y, z, w, other];
    let snapshot = async || {
        let mut v = Vec::new();
        for t in all {
            let term = get_term(s, t).await;
            v.push((t, term["deprecated"].clone(), term["replaced_by"].clone()));
        }
        v
    };
    let before = snapshot().await;
    assert_eq!(before[3].2["term_id"], json!(x));
    assert_eq!(before[2].2["term_id"], json!(w));
    for body in [
        json!({"representative": rep}),
        json!({"representative": rep, "deprecate_others": false}),
    ] {
        let (st, job) = unify(s, &g, body.clone()).await;
        assert_eq!(st, StatusCode::ACCEPTED, "{body}: {job}");
        assert_eq!(snapshot().await, before, "{body}：提交后");
        let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
        assert_eq!(job["status"], "done", "{job}");
        assert_eq!(snapshot().await, before, "{body}：任务结束后");
    }
    for id in &a {
        let tags = baseline(s, id).await["content"]["tags"].clone();
        assert_eq!(tags, json!(["k_rep", "k_other"]), "{id}");
    }
    server.stop().await;
    let db = rusqlite::Connection::open(server.data_dir.join("descrit.sqlite")).unwrap();
    let rows: Vec<(i64, i64, Option<i64>)> = db
        .prepare("SELECT term_id, deprecated, replaced_by FROM terms WHERE replaced_by IS NOT NULL ORDER BY term_id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let id = |t: u64| i64::try_from(t).unwrap();
    assert_eq!(rows, [(id(y), 1, Some(id(w))), (id(z), 1, Some(id(x)))]);
    drop(db);
    assert_counts_consistent(&server.data_dir);
}

/// 通过 `descrit-server dev-seed` 写入合成资源。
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

/// 在服务停止时用 Runtime 执行任务的前几步，然后丢弃：任务停在 running、部分资源已改写。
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

/// 统一任务中途退出（停在 running、已处理一步 200 个资源）后重启续跑：每个资源只有一条 term_unify 修订，结果与
/// 词条的 usage 一致；重启时启动检查通过。
#[tokio::test]
async fn unify_resumes_after_restart_without_duplicate_revisions() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    dev_seed(&data_dir, 1_500);
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data_dir.clone()),
        cpu_slots: Some(0),
        ..Options::default()
    })
    .await;
    let s = &server;
    let common = term_named(s, "seed_t00000").await;
    let users = common["usage"].as_u64().unwrap();
    assert!(users > 400, "两步之后还有剩余：{users}");
    let rep = create_term(s, "seed_common").await;
    let g = group(s, &[rep, common["term_id"].as_u64().unwrap()]).await;
    let (st, job) = unify(s, &g, json!({"representative": rep})).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = job["job_id"].as_str().unwrap().to_string();
    server.stop().await;
    run_partially(&data_dir, &job, 2); // 生成任务项 + 200 个资源
    server.set_cpu_slots(TestServer::default_cpu_slots());
    server.restart_with(|_| {}).await;
    let j = server.wait_job(&job).await;
    assert_eq!(
        j["result"],
        json!({"kind": "term_unify", "rewritten": users, "skipped": 0})
    );
    assert_eq!(get_term(&server, rep).await["usage"], users);
    server.stop().await;
    let db = rusqlite::Connection::open(data_dir.join("descrit.sqlite")).unwrap();
    let n = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        n("SELECT COUNT(*) FROM (SELECT asset_id FROM baseline_revisions WHERE action = 'term_unify'
             GROUP BY asset_id HAVING COUNT(*) > 1)"),
        0,
        "每个资源至多一条"
    );
    assert_eq!(
        n("SELECT COUNT(*) FROM baseline_revisions WHERE action = 'term_unify'"),
        users as i64
    );
    drop(db);
    assert_counts_consistent(&data_dir);
}

/// 一个任务的带 ID 列表的事件之间的最小间隔（收到的时刻）。
fn min_gap(times: &[Instant]) -> Option<Duration> {
    times.windows(2).map(|w| w[1] - w[0]).min()
}

/// 升级、撤销与统一任务中产生的带 ID 列表的事件（baseline / assets / review_batches.changed）按批合并，同一
/// 任务至多每个间隔一条（这里 400 ms）；合并后的 baseline.changed 覆盖任务改写的全部资源。
#[tokio::test]
async fn job_events_are_merged_per_interval_on_sqlite() {
    let dir = tempfile::tempdir().unwrap();
    let data_dir = dir.path().join("data");
    dev_seed(&data_dir, 3_000);
    let interval = Duration::from_millis(400);
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data_dir.clone()),
        batch_interval: Some(interval),
        ..Options::default()
    })
    .await;
    let s = &server;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    // 收集一个任务的事件直到它结束，返回 (类型, 收到的时刻, 事件)
    async fn run(events: &mut Events, s: &TestServer, job: &str) -> Vec<(String, Instant, Value)> {
        let mut out = Vec::new();
        // 请求本身推送的事件（如决定时的 review_batches.changed）都在它的 job.updated 之前：从这里开始计
        let mut started = false;
        loop {
            let Some(e) = events.next(Duration::from_secs(60)).await else {
                panic!("no events");
            };
            let this_job = e["type"] == "job.updated" && e["job"]["job_id"] == job;
            started |= this_job;
            let done = this_job && e["job"]["status"] == "done";
            if started {
                out.push((e["type"].as_str().unwrap().to_string(), Instant::now(), e));
            }
            if done {
                break;
            }
        }
        // 结束后最后一批（结束时等到距上次满一个间隔再推送）
        while let Some(e) = events.next(Duration::from_millis(1500)).await {
            out.push((e["type"].as_str().unwrap().to_string(), Instant::now(), e));
        }
        let _ = s;
        out
    }
    let check = |name: &str, got: &[(String, Instant, Value)], expect_assets: u64| {
        for kind in [
            "baseline.changed",
            "assets.changed",
            "review_batches.changed",
        ] {
            let times: Vec<Instant> = got
                .iter()
                .filter(|(k, ..)| k == kind)
                .map(|(_, t, _)| *t)
                .collect();
            if let Some(gap) = min_gap(&times) {
                assert!(
                    gap >= interval - Duration::from_millis(100),
                    "{name}: {kind} 间隔 {gap:?}（{} 条）",
                    times.len()
                );
            }
        }
        let revised: BTreeSet<String> = got
            .iter()
            .filter(|(k, ..)| k == "baseline.changed")
            .flat_map(|(_, _, e)| e["items"].as_array().unwrap().clone())
            .map(|i| i["asset_id"].as_str().unwrap().to_string())
            .collect();
        let full_refresh = got
            .iter()
            .any(|(k, _, e)| k == "baseline.changed" && e["items"].as_array().unwrap().is_empty());
        assert!(
            full_refresh || revised.len() as u64 == expect_assets,
            "{name}: {} / {expect_assets}",
            revised.len()
        );
        let n = got.iter().filter(|(k, ..)| k == "baseline.changed").count();
        assert!(n >= 2, "{name}: 测试数据应使任务跨过几个间隔（{n} 条）");
    };

    // 升级
    let (st, b) = s
        .post(
            BATCHES,
            BATCHES,
            json!({"title": "merge", "selection": {"kind": "filter", "filter": {"review_states": ["draft"]}},
                   "sample_rate": 0.001, "pass_threshold": 0.5, "sample_seed": "merge"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b}");
    let id = b["batch_id"].as_str().unwrap().to_string();
    let (sampled, _) = split(s, &id).await;
    for a in &sampled {
        confirm(s, a).await;
    }
    drain(&mut events).await;
    let job = decide(s, &id).await["job_id"].as_str().unwrap().to_string();
    let got = run(&mut events, s, &job).await;
    let promoted = batch(s, &id).await["promotion"]["promoted"]
        .as_u64()
        .unwrap();
    check("review_promote", &got, promoted);
    // 撤销
    let p = format!("{BATCHES}/{id}/revoke");
    let (st, b) = s
        .json(
            Method::POST,
            "/api/review-batches/{batch_id}/revoke",
            &p,
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{b}");
    let got = run(&mut events, s, b["job_id"].as_str().unwrap()).await;
    check("review_revoke", &got, promoted);
    // 统一
    let common = term_named(s, "seed_t00000").await;
    let users = common["usage"].as_u64().unwrap();
    let rep = create_term(s, "merge_rep").await;
    let g = group(s, &[rep, common["term_id"].as_u64().unwrap()]).await;
    drain(&mut events).await;
    let (st, job) = unify(s, &g, json!({"representative": rep})).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let got = run(&mut events, s, job["job_id"].as_str().unwrap()).await;
    check("term_unify", &got, users);
    drop(events);
    server.stop().await;
    assert_counts_consistent(&data_dir);
}

/// 契约 `63e3fe3`：只有 open 批次成员的入批修订随统一更新。统一任务在批次决定之后、升级任务处理之前
/// 改写基准时，未抽中成员的入批修订不更新，升级时按修订变化跳过（不升级、没有 batch_pass 修订）。
#[tokio::test]
async fn unify_between_decide_and_promotion_on_sqlite() {
    let mut server = fake_server().await;
    let ids = import(&server, "between", 5, 90).await;
    annotate(&server, &ids).await;
    let s = &server;
    let b = create_batch(s, &ids, 0.2, "between").await;
    let id = b["batch_id"].as_str().unwrap().to_string();
    let (sampled, unsampled) = split(s, &id).await;
    assert_eq!((sampled.len(), unsampled.len()), (1, 4));
    confirm(s, &sampled[0]).await;
    let long_hair = term_named(s, "long_hair").await["term_id"]
        .as_u64()
        .unwrap();
    let rep = create_term(s, "hair_long").await;
    let g = group(s, &[rep, long_hair]).await;
    // 两个任务都排队：统一任务在前（提交时批次仍为 open），升级任务在后；同一时间只执行一个
    server.set_cpu_slots(0);
    server.restart_with(|_| {}).await;
    let s = &server;
    let (st, u) = unify(s, &g, json!({"representative": rep})).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{u}");
    let unify_job = u["job_id"].as_str().unwrap().to_string();
    let promote = decide(s, &id).await["job_id"].as_str().unwrap().to_string();
    let entries: Vec<(String, Value)> = members(s, &id)
        .await
        .into_iter()
        .filter(|m| m["sampled"] == false)
        .map(|m| {
            (
                m["asset_id"].as_str().unwrap().to_string(),
                m["entry_revision"].clone(),
            )
        })
        .collect();
    server.set_cpu_slots(1);
    server.restart_with(|_| {}).await;
    let s = &server;
    let j = s.wait_job(&unify_job).await;
    assert_eq!(j["status"], "done", "{j}");
    let j = s.wait_job(&promote).await;
    assert_eq!(
        j["result"],
        json!({"kind": "review_promote", "changed": 0, "skipped": 4})
    );
    let now = members(s, &id).await;
    for (a, entry) in &entries {
        let m = now.iter().find(|m| m["asset_id"] == a.as_str()).unwrap();
        assert_eq!(
            (&m["entry_revision"], &m["promotion"]),
            (entry, &json!("skipped")),
            "{a}：入批修订不随统一更新，升级时跳过"
        );
        let b = baseline(s, a).await;
        assert_eq!(b["review_state"], "draft");
        assert_eq!(b["revision"], entry.as_u64().unwrap() + 1, "只有统一的修订");
        assert!(
            b["content"]["tags"]
                .as_array()
                .unwrap()
                .contains(&json!("hair_long"))
        );
        assert!(
            revisions(s, a)
                .await
                .iter()
                .all(|r| r["action"] != "batch_pass")
        );
    }
    assert_eq!(
        batch(s, &id).await["promotion"],
        json!({"promoted": 0, "skipped": 4, "revoked": 0, "still_sampled": 0})
    );
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}
