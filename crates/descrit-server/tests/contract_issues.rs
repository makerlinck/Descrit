//! M2b 契约测试：问题队列的每个接口，契约声明的全部状态码都被请求到，响应体按契约 schema 校验（401 由
//! contract.rs 的 `every_protected_operation_requires_auth` 覆盖）；以及真实 SQLite 上的场景：两种自动问题
//! 在每个触发点的打开与解决、dismiss 之后条件消失与再次出现、reopen 与 resolve 的适用范围、计数与列表一致、
//! 回收站与清空回收站、事件。

mod common;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use common::*;
use descrit_app::testing::{FakeModels, TEST_MODEL};
use reqwest::multipart::{Form, Part};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const ISSUES: &str = "/api/issues";
const STATS: &str = "/api/issues/stats";
const DISMISS: &str = "/api/issues/dismiss";
const RESOLVE: &str = "/api/issues/resolve";
const REOPEN: &str = "/api/issues/reopen";
const QUIET: Duration = Duration::from_millis(300);

async fn fake_server() -> (TestServer, Arc<FakeModels>) {
    let models = Arc::new(FakeModels::default());
    let server = TestServer::start_with(Options {
        models: Some(models.clone()),
        ..Options::default()
    })
    .await;
    (server, models)
}

async fn seed(s: &TestServer, n: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("issues/{i:02}.png")),
            &png(40 + u32::from(i), 30, i),
        );
    }
    let job = s.import_dir(&s.import_root.join("issues")).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut assets = s.assets(json!({})).await;
    assets.sort_by_key(|a| a["title"].as_str().unwrap().to_string());
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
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

async fn commit(s: &TestServer, asset: &str, action: &str, tags: &[&str]) {
    let rev = baseline(s, asset).await["revision"].clone();
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
            json!({"action": action, "expected_revision": rev,
                   "content": {"tags": tags, "nl": null, "nl_links": [], "rating": null, "items": []}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

/// 只标注 tags；阈值不同时是新的一次运行（不沿用上次拒绝的条目）。
async fn annotate(s: &TestServer, asset: &str, threshold: f64) {
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [asset]},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "kinds": ["tags"],
                             "general_threshold": threshold}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
}

async fn pending_proposals(s: &TestServer, asset: &str) -> Vec<String> {
    let (st, list) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("/api/assets/{asset}/proposals"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{list}");
    list["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["status"] == "pending")
        .map(|p| p["proposal_id"].as_str().unwrap().to_string())
        .collect()
}

async fn reject_all(s: &TestServer, asset: &str) {
    for p in pending_proposals(s, asset).await {
        let path = format!("/api/proposals/{p}/reject");
        let (st, r) = s
            .post("/api/proposals/{proposal_id}/reject", &path, json!({}))
            .await;
        assert_eq!(st, StatusCode::OK, "{r}");
    }
}

/// 全部问题（逐页，limit 2）。
async fn list_all(s: &TestServer, query: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let mut cursor: Option<String> = None;
    loop {
        let mut path = format!("{ISSUES}?limit=2&{query}");
        if let Some(c) = &cursor {
            path.push_str(&format!("&cursor={c}"));
        }
        let (st, page) = s.get(ISSUES, &path).await;
        assert_eq!(st, StatusCode::OK, "{page}");
        out.extend(page["items"].as_array().unwrap().iter().cloned());
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_string()),
            None => return out,
        }
    }
}

const ALL: &str = "status=open&status=dismissed&status=resolved";

fn subject(issue: &Value) -> String {
    match issue["kind"].as_str().unwrap() {
        "pending_proposals" => issue["asset"]["asset_id"].as_str().unwrap().to_string(),
        "unknown_terms" => issue["term"]["term_id"].to_string(),
        other => panic!("{other}"),
    }
}

/// 某个主题的问题，按创建顺序：`open`、`dismissed`、`resolved:system` 或 `resolved:human`。
async fn states(s: &TestServer, kind: &str, of: &str) -> Vec<String> {
    let mut v: Vec<String> = list_all(s, &format!("kind={kind}&{ALL}"))
        .await
        .into_iter()
        .filter(|i| subject(i) == of)
        .map(|i| match i["resolved_by"].as_str() {
            Some(by) => format!("{}:{by}", i["status"].as_str().unwrap()),
            None => i["status"].as_str().unwrap().to_string(),
        })
        .collect();
    v.reverse();
    v
}

async fn issue_ids(s: &TestServer, kind: &str, of: &str) -> Vec<String> {
    let mut v: Vec<String> = list_all(s, &format!("kind={kind}&{ALL}"))
        .await
        .into_iter()
        .filter(|i| subject(i) == of)
        .map(|i| i["issue_id"].as_str().unwrap().to_string())
        .collect();
    v.reverse();
    v
}

/// 问题本身的字段（不含嵌入的资源摘要）。
async fn issue_by_id(s: &TestServer, kind: &str, id: &str) -> Value {
    let mut issue = list_all(s, &format!("kind={kind}&{ALL}"))
        .await
        .into_iter()
        .find(|i| i["issue_id"] == id)
        .unwrap();
    issue.as_object_mut().unwrap().remove("asset");
    issue
}

async fn act(s: &TestServer, path: &str, selection: Value) -> u64 {
    let (st, r) = s.post(path, path, json!({"selection": selection})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    r["count"].as_u64().unwrap()
}

/// 计数与列表一致：stats 的各项等于列表中的问题数；AssetSummary.issue_count 等于该资源 open 的
/// pending_proposals 问题数；with_issues、has_issues（单独与组合条件下的 total 与集合）都由它得到。
async fn check_counts(s: &TestServer) {
    let (st, stats) = s.get(STATS, STATS).await;
    assert_eq!(st, StatusCode::OK);
    let open = list_all(s, "status=open").await;
    let dismissed = list_all(s, "status=dismissed").await;
    let by_kind = |items: &[Value]| -> BTreeMap<String, u64> {
        let mut m: BTreeMap<String, u64> = [
            "pending_proposals",
            "unknown_terms",
            "batch_failed",
            "batch_defects",
            "patch_stale",
        ]
        .into_iter()
        .map(|k| (k.to_string(), 0))
        .collect();
        for i in items {
            *m.get_mut(i["kind"].as_str().unwrap()).unwrap() += 1;
        }
        m
    };
    assert_eq!(stats["open"], open.len() as u64, "{stats}");
    assert_eq!(
        serde_json::to_value(by_kind(&open)).unwrap(),
        stats["open_by_kind"]
    );
    assert_eq!(
        serde_json::to_value(by_kind(&dismissed)).unwrap(),
        stats["dismissed_by_kind"]
    );
    let mut per_asset: BTreeMap<String, u64> = BTreeMap::new();
    for i in open.iter().filter(|i| i["kind"] == "pending_proposals") {
        *per_asset.entry(subject(i)).or_default() += 1;
    }
    let assets = s.assets(json!({})).await;
    for a in &assets {
        let id = a["asset_id"].as_str().unwrap();
        assert_eq!(
            a["issue_count"],
            per_asset.get(id).copied().unwrap_or(0),
            "issue_count of {id}"
        );
    }
    let with: BTreeSet<String> = assets
        .iter()
        .filter(|a| a["issue_count"].as_u64().unwrap() > 0)
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect();
    let (_, library) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(library["with_issues"], with.len() as u64, "{library}");
    let query = |filter: Value| async move {
        let (st, page) = s
            .post(
                "/api/assets/query",
                "/api/assets/query",
                json!({"filter": filter, "limit": 500}),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{page}");
        let ids: BTreeSet<String> = page["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|a| a["asset_id"].as_str().unwrap().to_string())
            .collect();
        (page["total"].as_u64().unwrap(), ids)
    };
    assert_eq!(
        query(json!({"has_issues": true})).await,
        (with.len() as u64, with.clone())
    );
    let without: BTreeSet<String> = assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .filter(|a| !with.contains(a))
        .collect();
    assert_eq!(
        query(json!({"has_issues": false})).await,
        (without.len() as u64, without)
    );
    // 与其它条件组合（计数走归并或逐行的路径）
    for (filter, keep) in [
        (
            json!({"has_issues": true, "review_states": ["verified"]}),
            "verified",
        ),
        (
            json!({"has_issues": true, "review_states": ["draft", "empty"]}),
            "draft|empty",
        ),
    ] {
        let want: BTreeSet<String> = assets
            .iter()
            .filter(|a| {
                with.contains(a["asset_id"].as_str().unwrap())
                    && keep.split('|').any(|k| a["review_state"] == k)
            })
            .map(|a| a["asset_id"].as_str().unwrap().to_string())
            .collect();
        assert_eq!(
            query(filter.clone()).await,
            (want.len() as u64, want),
            "{filter}"
        );
    }
    let (_, tagged) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {"has_issues": true, "tags_include": ["1girl"]}, "limit": 500}),
        )
        .await;
    for a in tagged["items"].as_array().unwrap() {
        assert!(with.contains(a["asset_id"].as_str().unwrap()));
    }
}

fn has(events: &[Value], kind: &str) -> bool {
    events.iter().any(|e| e["type"] == kind)
}

fn assets_in(events: &[Value]) -> BTreeSet<String> {
    events
        .iter()
        .filter(|e| e["type"] == "assets.changed")
        .flat_map(|e| e["asset_ids"].as_array().unwrap().clone())
        .map(|a| a.as_str().unwrap().to_string())
        .collect()
}

async fn drain(events: &mut Events) {
    while events.next(QUIET).await.is_some() {}
}

/// 任务结束后，它最后一批合并的事件可能晚到（同一任务至多每秒一条）：等更久再读掉。
async fn settle(events: &mut Events) {
    while events.next(Duration::from_millis(1500)).await.is_some() {}
}

/// 等到 issues.changed（以及同一次写入的其它事件）为止。
async fn until_issues(events: &mut Events) -> Vec<Value> {
    let mut seen = events.collect_until(|e| has(e, "issues.changed")).await;
    while let Some(e) = events.next(QUIET).await {
        seen.push(e);
    }
    seen
}

/// listIssues、getIssueStats、dismissIssues、resolveIssues、reopenIssues 的每个状态码（401 另测）。
#[tokio::test]
async fn issues_every_status() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let assets = seed(s, 2).await;
    commit(s, &assets[0], "verify", &["mystery"]).await;
    annotate(s, &assets[0], 0.5).await;

    // listIssues 200（默认 open；类型与状态可重复；四种形状中的两种）、400
    let (st, page) = s.get(ISSUES, ISSUES).await;
    assert_eq!(st, StatusCode::OK);
    let kinds: BTreeSet<&str> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["kind"].as_str().unwrap())
        .collect();
    assert_eq!(
        kinds,
        BTreeSet::from(["pending_proposals", "unknown_terms"])
    );
    let pending = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "pending_proposals")
        .unwrap()
        .clone();
    assert_eq!(pending["asset"]["asset_id"], assets[0]);
    assert_eq!(pending["asset"]["review_state"], "verified");
    assert_eq!(pending["asset"]["pending_proposals"], 1);
    assert_eq!(pending["status"], "open");
    assert_eq!(pending["closed_at"], Value::Null);
    let unknown = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["kind"] == "unknown_terms")
        .unwrap()
        .clone();
    assert_eq!(unknown["term"]["name"], "mystery");
    assert_eq!(unknown["usage"], 1);
    let (st, page) = s
        .get(
            ISSUES,
            &format!("{ISSUES}?kind=unknown_terms&kind=batch_failed&status=open&status=resolved"),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(page["items"].as_array().unwrap().len(), 1);
    let (st, page) = s.get(ISSUES, &format!("{ISSUES}?limit=1")).await;
    assert_eq!(st, StatusCode::OK);
    assert!(page["next_cursor"].is_string());
    for bad in [
        "kind=bogus",
        "status=closed",
        "limit=0",
        "limit=501",
        "limit=x",
        "cursor=zz",
    ] {
        let (st, e) = s.get(ISSUES, &format!("{ISSUES}?{bad}")).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }

    // getIssueStats 200
    let (st, stats) = s.get(STATS, STATS).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(stats["open"], 2);
    assert_eq!(stats["open_by_kind"]["pending_proposals"], 1);
    assert_eq!(stats["dismissed_by_kind"]["unknown_terms"], 0);

    // 三个动作：200（ids 与 filter），400
    let id = pending["issue_id"].as_str().unwrap();
    for path in [DISMISS, RESOLVE, REOPEN] {
        let (st, r) = s
            .post(
                path,
                path,
                json!({"selection": {"kind": "ids", "ids": [id]}}),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{path}: {r}");
        let (st, r) = s
            .post(
                path,
                path,
                json!({"selection": {"kind": "filter", "filter": {"status": "resolved"}}}),
            )
            .await;
        assert_eq!(
            (st, r["count"].as_u64()),
            (StatusCode::OK, Some(0)),
            "{path}"
        );
        let many: Vec<String> = (0..1001)
            .map(|i| format!("01ARZ3NDEKTSV4RRFFQ{i:07}"))
            .collect();
        for bad in [
            json!({}),
            json!({"selection": {"kind": "ids", "ids": []}}),
            json!({"selection": {"kind": "ids", "ids": [id, id]}}),
            json!({"selection": {"kind": "ids", "ids": ["not-a-ulid"]}}),
            json!({"selection": {"kind": "ids", "ids": many}}),
            json!({"selection": {"kind": "filter", "filter": {}}}),
            json!({"selection": {"kind": "filter", "filter": {"status": "open", "kinds": ["bogus"]}}}),
            json!({"selection": {"kind": "filter", "filter": {"status": "open"}, "x": 1}}),
            json!({"selection": {"kind": "everything"}}),
            json!({"selection": {"kind": "ids", "ids": [id]}, "extra": true}),
        ] {
            let (st, e) = s.post(path, path, bad.clone()).await;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{path} {bad}: {e}");
        }
    }
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// pending_proposals 在每个触发点的打开与解决（真实 SQLite + FakeModels）：标注任务的一项（打开）、直接拒绝
/// 最后一条待审提议（解决）、人工提交接受全部条目（解决）、存草稿（不再是 verified，解决）、移入回收站（解决）、
/// 移出回收站（新问题）、清空回收站（删除）。每一步推送 issues.changed 与该资源的 assets.changed、
/// library.changed，计数与列表一致。
#[tokio::test]
async fn pending_proposals_triggers_on_sqlite() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let assets = seed(s, 2).await;
    let a = &assets[0];
    let kind = "pending_proposals";
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    commit(s, a, "verify", &["1girl"]).await;
    commit(s, &assets[1], "verify", &["1girl"]).await;
    assert!(states(s, kind, a).await.is_empty());
    drain(&mut ev).await;

    // 标注任务的一项：verified 的资源只产生提议 → 打开（任务中的事件按批合并）
    annotate(s, a, 0.5).await;
    let seen = until_issues(&mut ev).await;
    assert!(assets_in(&seen).contains(a.as_str()) && has(&seen, "library.changed"));
    assert_eq!(states(s, kind, a).await, ["open"]);
    check_counts(s).await;

    // 直接拒绝最后一条待审提议 → 解决
    reject_all(s, a).await;
    let seen = until_issues(&mut ev).await;
    assert!(assets_in(&seen).contains(a.as_str()));
    assert_eq!(states(s, kind, a).await, ["resolved:system"]);
    check_counts(s).await;

    // 人工提交接受全部条目 → 解决（先再开一个）
    annotate(s, a, 0.6).await;
    assert_eq!(states(s, kind, a).await, ["resolved:system", "open"]);
    drain(&mut ev).await;
    commit(s, a, "verify", &["1girl", "solo", "long_hair", "alice"]).await;
    assert!(pending_proposals(s, a).await.is_empty());
    let seen = until_issues(&mut ev).await;
    assert!(assets_in(&seen).contains(a.as_str()));
    assert_eq!(
        states(s, kind, a).await,
        ["resolved:system", "resolved:system"]
    );

    // 存草稿 → 不再是 verified → 解决；草稿上的待审提议不开问题
    annotate(s, a, 0.1).await;
    assert_eq!(states(s, kind, a).await.last().unwrap(), "open");
    drain(&mut ev).await;
    commit(s, a, "save_draft", &["1girl"]).await;
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, a).await.last().unwrap(), "resolved:system");
    assert!(!pending_proposals(s, a).await.is_empty());
    check_counts(s).await;

    // 回到 verified（仍有待审提议）→ 新问题；移入回收站 → 解决；移出 → 新问题
    commit(s, a, "verify", &["1girl"]).await;
    assert_eq!(states(s, kind, a).await.len(), 4);
    drain(&mut ev).await;
    let (st, _) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            json!({"selection": {"kind": "ids", "ids": [a]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let seen = until_issues(&mut ev).await;
    assert!(assets_in(&seen).contains(a.as_str()));
    assert_eq!(states(s, kind, a).await.last().unwrap(), "resolved:system");
    check_counts(s).await;
    let (st, _) = s
        .post(
            "/api/assets/restore",
            "/api/assets/restore",
            json!({"selection": {"kind": "ids", "ids": [a]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, a).await.len(), 5);
    assert_eq!(states(s, kind, a).await.last().unwrap(), "open");
    check_counts(s).await;

    // 清空回收站：删除该资源的问题（列表与计数中都没有了）
    let (st, _) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            json!({"selection": {"kind": "ids", "ids": [a]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    drain(&mut ev).await;
    let (st, job) = s
        .post("/api/trash/empty", "/api/trash/empty", json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    until_issues(&mut ev).await;
    assert!(states(s, kind, a).await.is_empty());
    check_counts(s).await;
    drop(ev);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

async fn import_csv(s: &TestServer, name: &str, body: &str, enabled: bool) -> String {
    let form = Form::new()
        .part(
            "file",
            Part::bytes(body.as_bytes().to_vec()).file_name(format!("{name}.csv")),
        )
        .part(
            "options",
            Part::text(json!({"name": name, "format": "csv", "enabled": enabled}).to_string())
                .mime_str("application/json")
                .unwrap(),
        );
    let path = "/api/reference-vocabularies";
    let (st, v) = s
        .send(path, s.req(Method::POST, path).multipart(form))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    v["vocabulary_id"].as_str().unwrap().to_string()
}

async fn term_id(s: &TestServer, name: &str) -> String {
    let (st, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": [name]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    r["items"][0]["exact"]["term_id"].to_string()
}

async fn patch_vocabulary(s: &TestServer, id: &str, body: Value) {
    let (st, r) = s
        .json(
            Method::PATCH,
            "/api/reference-vocabularies/{vocabulary_id}",
            &format!("/api/reference-vocabularies/{id}"),
            Some(body),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

/// unknown_terms 在每个触发点的打开与解决（真实 SQLite + FakeModels）：提交新建被使用的 unknown 词条（打开）、
/// 没有被使用的 unknown 词条（不开）、PATCH /api/terms 改分类（解决）与改回（新问题）、提交去掉它（usage 降为
/// 0，解决）、参考词库的导入 / 启用 / 映射 / 排序 / 模型登记（unknown 的补全，解决）、自动填充新建 unknown
/// 词条（打开）、清空回收站（usage 降为 0，解决）。每一步推送 issues.changed。
#[tokio::test]
async fn unknown_terms_triggers_on_sqlite() {
    let (mut server, models) = fake_server().await;
    let s = &server;
    let assets = seed(s, 3).await;
    let a = &assets[0];
    let kind = "unknown_terms";
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    drain(&mut ev).await;

    // 提交：新建的 mystery 不在任何参考词库中 → unknown、usage 1 → 打开
    commit(s, a, "verify", &["mystery", "1girl"]).await;
    until_issues(&mut ev).await;
    let mystery = term_id(s, "mystery").await;
    assert_eq!(states(s, kind, &mystery).await, ["open"]);
    assert!(states(s, kind, &term_id(s, "1girl").await).await.is_empty());
    // 新建、没有被使用的 unknown 词条不开问题
    let (st, idle) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": "idle", "category": "unknown"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    assert!(
        states(s, kind, &idle["term_id"].to_string())
            .await
            .is_empty()
    );
    check_counts(s).await;

    // PATCH /api/terms 改分类 → 解决；改回 unknown → 新问题
    let recategorize = |id: String, category: &'static str| async move {
        let (st, r) = s
            .json(
                Method::PATCH,
                "/api/terms/{term_id}",
                &format!("/api/terms/{id}"),
                Some(json!({"category": category})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{r}");
    };
    drain(&mut ev).await;
    recategorize(mystery.clone(), "general").await;
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, &mystery).await, ["resolved:system"]);
    recategorize(mystery.clone(), "unknown").await;
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, &mystery).await, ["resolved:system", "open"]);
    // 只改特征不重新判断（也不推送 issues.changed）
    drain(&mut ev).await;
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{mystery}"),
            Some(json!({"traits": ["framing"]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let seen = ev.collect_until(|e| has(e, "terms.changed")).await;
    assert!(!has(&seen, "issues.changed"));
    ev.assert_quiet(QUIET).await;

    // 提交去掉它（usage 降为 0）→ 解决
    commit(s, a, "verify", &["1girl"]).await;
    until_issues(&mut ev).await;
    assert_eq!(
        states(s, kind, &mystery).await,
        ["resolved:system", "resolved:system"]
    );
    commit(s, a, "verify", &["1girl", "mystery"]).await;
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, &mystery).await.len(), 3);

    // 导入：含 mystery（0 → general）→ 补全 → 解决
    import_csv(s, "tags", "mystery,0\nzeta,0\n", true).await;
    let seen = until_issues(&mut ev).await;
    assert!(has(&seen, "reference_vocabularies.changed") && has(&seen, "terms.changed"));
    assert_eq!(
        states(s, kind, &mystery).await.last().unwrap(),
        "resolved:system"
    );

    // 启用：停用时导入的参考词库中有 riddle；启用后补全 → 解决
    let off = import_csv(s, "off", "riddle,4\n", false).await;
    commit(s, a, "verify", &["1girl", "mystery", "riddle"]).await;
    let riddle = term_id(s, "riddle").await;
    assert_eq!(states(s, kind, &riddle).await, ["open"]);
    drain(&mut ev).await;
    patch_vocabulary(s, &off, json!({"enabled": true})).await;
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, &riddle).await, ["resolved:system"]);

    // 映射：来源分类 7 没有映射（unknown），映射为 meta 后补全 → 解决
    let nine = import_csv(s, "nine", "puzzle,7\n", true).await;
    commit(s, a, "verify", &["1girl", "puzzle"]).await;
    let puzzle = term_id(s, "puzzle").await;
    assert_eq!(states(s, kind, &puzzle).await, ["open"]);
    drain(&mut ev).await;
    patch_vocabulary(s, &nine, json!({"category_map": {"7": "meta"}})).await;
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, &puzzle).await, ["resolved:system"]);

    // 排序：POST /api/terms 新建的 unknown 词条不做补全；zeta 在已启用的参考词库中有分类，排序时补全 → 解决
    let (st, _) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": "zeta", "category": "unknown"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    commit(s, a, "verify", &["1girl", "zeta"]).await;
    let zeta = term_id(s, "zeta").await;
    assert_eq!(states(s, kind, &zeta).await, ["open"]);
    let (_, list) = s
        .get("/api/reference-vocabularies", "/api/reference-vocabularies")
        .await;
    let mut order: Vec<Value> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v["vocabulary_id"].clone())
        .collect();
    order.reverse();
    drain(&mut ev).await;
    let path = "/api/reference-vocabularies/order";
    let (st, r) = s.post(path, path, json!({"vocabulary_ids": order})).await;
    assert_eq!(st, StatusCode::OK, "{r}");
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, &zeta).await, ["resolved:system"]);

    // 模型登记：标签表更新后新增的名称有分类 → 补全 → 解决
    let (st, _) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": "novel_tag", "category": "unknown"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    commit(s, a, "verify", &["1girl", "novel_tag"]).await;
    let novel = term_id(s, "novel_tag").await;
    assert_eq!(states(s, kind, &novel).await, ["open"]);
    models.update(|m| {
        let rating = m.models[TEST_MODEL].rating;
        let mut model = descrit_app::testing::fake_model(
            TEST_MODEL,
            &[
                ("1girl", descrit_app::TagCategory::General, 0.98),
                ("novel_tag", descrit_app::TagCategory::General, 0.1),
            ],
            rating,
        );
        model.table.sha256 = "f".repeat(64);
        model.info.tags_sha256 = Some("f".repeat(64));
        m.models.insert(TEST_MODEL.into(), model);
    });
    drain(&mut ev).await;
    let (st, _) = s
        .post("/api/models/rescan", "/api/models/rescan", json!({}))
        .await;
    assert_eq!(st, StatusCode::OK);
    // 模型登记或更新推送 reference_vocabularies.changed，unknown 词条改了分类时加 terms.changed
    let seen = until_issues(&mut ev).await;
    assert!(
        has(&seen, "reference_vocabularies.changed") && has(&seen, "terms.changed"),
        "{seen:?}"
    );
    assert_eq!(states(s, kind, &novel).await, ["resolved:system"]);
    check_counts(s).await;

    // 自动填充：模型的参考词库只映射来源分类 4，自动填充新建的 general 标签是 unknown → 打开
    let model = {
        let (_, models) = s.get("/api/models", "/api/models").await;
        models["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|m| m["model_id"] == TEST_MODEL)
            .unwrap()["reference_vocabulary_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    patch_vocabulary(s, &model, json!({"category_map": {"4": "character"}})).await;
    models.update(|m| {
        let rating = m.models[TEST_MODEL].rating;
        let mut model = descrit_app::testing::fake_model(
            TEST_MODEL,
            &[("fresh_tag", descrit_app::TagCategory::General, 0.98)],
            rating,
        );
        model.table.sha256 = "e".repeat(64);
        model.info.tags_sha256 = Some("e".repeat(64));
        m.models.insert(TEST_MODEL.into(), model);
    });
    s.post("/api/models/rescan", "/api/models/rescan", json!({}))
        .await;
    drain(&mut ev).await;
    let empty = &assets[1];
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [empty]},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "kinds": ["tags"]}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        baseline(s, empty).await["content"]["tags"],
        json!(["fresh_tag"])
    );
    until_issues(&mut ev).await;
    let fresh = term_id(s, "fresh_tag").await;
    assert_eq!(states(s, kind, &fresh).await, ["open"]);

    // 清空回收站：只被回收站中的资源使用的 unknown 词条 → usage 降为 0 → 解决
    let b = &assets[2];
    commit(s, b, "verify", &["lonely"]).await;
    let lonely = term_id(s, "lonely").await;
    assert_eq!(states(s, kind, &lonely).await, ["open"]);
    s.post(
        "/api/assets/trash",
        "/api/assets/trash",
        json!({"selection": {"kind": "ids", "ids": [b]}}),
    )
    .await;
    assert_eq!(states(s, kind, &lonely).await, ["open"], "usage 含回收站");
    drain(&mut ev).await;
    let (_, job) = s
        .post("/api/trash/empty", "/api/trash/empty", json!({}))
        .await;
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    until_issues(&mut ev).await;
    assert_eq!(states(s, kind, &lonely).await, ["resolved:system"]);
    assert!(
        states(s, kind, &idle["term_id"].to_string())
            .await
            .is_empty()
    );
    check_counts(s).await;
    drop(ev);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// dismiss 之后条件消失保持 dismissed、条件再次出现时开新问题；reopen 只对条件仍成立的 dismissed 问题；
/// resolve 对自动问题不做任何事；filter 选择在一个事务内处理；返回改变的数量；dismiss / reopen 改变
/// issue_count 与 has_issues（推送该资源的 assets.changed 与 library.changed）。
#[tokio::test]
async fn dismiss_reopen_and_resolve_on_sqlite() {
    let (mut server, _models) = fake_server().await;
    let s = &server;
    let assets = seed(s, 3).await;
    let (a, b) = (&assets[0], &assets[1]);
    let kind = "pending_proposals";
    for x in [a, b] {
        commit(s, x, "verify", &["1girl"]).await;
        annotate(s, x, 0.5).await;
    }
    commit(s, &assets[2], "verify", &["mystery"]).await;
    check_counts(s).await;
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    settle(&mut ev).await;

    let first = issue_ids(s, kind, a).await[0].clone();
    let ids = json!({"kind": "ids", "ids": [first]});
    assert_eq!(
        act(s, RESOLVE, ids.clone()).await,
        0,
        "自动问题不能手动解决"
    );
    assert_eq!(act(s, REOPEN, ids.clone()).await, 0, "不是 dismissed");
    ev.assert_quiet(QUIET).await;
    assert_eq!(act(s, DISMISS, ids.clone()).await, 1);
    let seen = until_issues(&mut ev).await;
    assert_eq!(assets_in(&seen), BTreeSet::from([a.clone()]));
    assert!(has(&seen, "library.changed"));
    assert_eq!(states(s, kind, a).await, ["dismissed"]);
    check_counts(s).await;
    assert_eq!(act(s, DISMISS, ids.clone()).await, 0);
    // 条件仍成立：可以重新打开（issues.changed 与该资源的 assets.changed、library.changed）
    assert_eq!(act(s, REOPEN, ids.clone()).await, 1);
    let seen = until_issues(&mut ev).await;
    assert_eq!(assets_in(&seen), BTreeSet::from([a.clone()]));
    assert!(has(&seen, "library.changed"));
    assert_eq!(states(s, kind, a).await, ["open"]);
    assert_eq!(act(s, DISMISS, ids.clone()).await, 1);

    // 条件消失：保持 dismissed（updated_at 不变）；不能重新打开；条件再次出现时开新问题
    let before = issue_by_id(s, kind, &first).await;
    tokio::time::sleep(Duration::from_millis(5)).await;
    reject_all(s, a).await;
    assert_eq!(states(s, kind, a).await, ["dismissed"]);
    assert_eq!(
        issue_by_id(s, kind, &first).await,
        before,
        "问题看得到的字段都不变"
    );
    assert_eq!(act(s, REOPEN, ids.clone()).await, 0);
    annotate(s, a, 0.6).await;
    assert_eq!(states(s, kind, a).await, ["dismissed", "open"]);
    assert_eq!(
        act(s, REOPEN, ids.clone()).await,
        0,
        "已有新的 current 问题"
    );
    check_counts(s).await;
    settle(&mut ev).await;

    // filter 选择：一个事务内处理；按类型
    let filter = |status: &str, kinds: Value| json!({"kind": "filter", "filter": {"status": status, "kinds": kinds}});
    assert_eq!(
        act(s, DISMISS, filter("open", json!(["unknown_terms"]))).await,
        1,
        "mystery"
    );
    drain(&mut ev).await;
    assert_eq!(act(s, DISMISS, filter("open", json!([]))).await, 2);
    let seen = until_issues(&mut ev).await;
    assert_eq!(assets_in(&seen), BTreeSet::from([a.clone(), b.clone()]));
    let (_, stats) = s.get(STATS, STATS).await;
    assert_eq!(stats["open"], 0);
    assert_eq!(stats["dismissed_by_kind"]["pending_proposals"], 3);
    assert_eq!(stats["dismissed_by_kind"]["unknown_terms"], 1);
    check_counts(s).await;
    assert_eq!(act(s, RESOLVE, filter("dismissed", json!([]))).await, 0);
    assert_eq!(
        act(s, REOPEN, filter("dismissed", json!(["pending_proposals"]))).await,
        2,
        "条件不再成立的那个不重新打开"
    );
    assert_eq!(act(s, REOPEN, filter("dismissed", json!([]))).await, 1);
    assert_eq!(act(s, DISMISS, filter("resolved", json!([]))).await, 0);
    // 不存在的 ID 忽略
    assert_eq!(
        act(
            s,
            DISMISS,
            json!({"kind": "ids", "ids": ["01ARZ3NDEKTSV4RRFFQ69G5FAV"]})
        )
        .await,
        0
    );
    check_counts(s).await;
    drop(ev);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}
