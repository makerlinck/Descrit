//! M3 场景（真实 SQLite，经 HTTP）：数据集成员与回收站（B5）、删除与 blob 回收（B5）、导出到服务器目录（B9）、
//! 事件（B10，plans/M3-datasets.md §3.4.11 每一行）。每个场景结束时核对计数与不变量（`assert_counts_consistent`）。

mod common;
mod m3;

use std::collections::BTreeMap;
use std::time::Duration;

use common::*;
use m3::*;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const QUIET: Duration = Duration::from_millis(400);

async fn tags_profile(s: &TestServer) -> String {
    profile(
        s,
        "tags",
        config(json!({"render": {"format": "tags", "underscore": "space"}})),
    )
    .await["profile_id"]
        .as_str()
        .unwrap()
        .to_string()
}

async fn dataset_view(s: &TestServer, id: &str) -> Value {
    let (st, d) = s.get(DATASET, &format!("/api/datasets/{id}")).await;
    assert_eq!(st, StatusCode::OK, "{d}");
    d
}

async fn trash(s: &TestServer, ids: &[&String]) {
    let (st, r) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            json!({"selection": {"kind": "ids", "ids": ids}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
}

async fn empty_trash(s: &TestServer) {
    let (st, job) = s
        .post("/api/trash/empty", "/api/trash/empty", json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    s.wait_job(job["job_id"].as_str().unwrap()).await;
}

/// 成员（B5）：从集合、当前筛选、当前选择新建；之后修改或删除来源集合不影响成员；加入、移除；回收站中的成员留在
/// 列表中、不进入构建、恢复后回来；`AssetFilter.dataset_id` 与漏斗跳转用的 has_* 条件。
#[tokio::test]
async fn members_come_from_a_selection_and_stay_independent() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = import(s, "m", 4, 3).await;
    commit(s, &ids[0], "verify", &["1girl"], Some("general")).await;
    commit(s, &ids[1], "verify", &["1girl"], None).await;
    let (st, coll) = s
        .post(
            "/api/collections",
            "/api/collections",
            json!({"name": "c", "kind": "manual"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let coll = coll["collection_id"].as_str().unwrap().to_string();
    let (st, _) = s
        .post(
            "/api/collections/{collection_id}/members/add",
            &format!("/api/collections/{coll}/members/add"),
            json!({"selection": {"kind": "ids", "ids": &ids[..3]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    // 从集合新建（界面传该集合的筛选）
    let (st, d) = s
        .post(
            DATASETS,
            DATASETS,
            json!({"name": "from collection", "selection": {"kind": "filter", "filter": {"collection_id": coll}}}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{d}");
    let ds = d["dataset_id"].as_str().unwrap().to_string();
    assert_eq!(d["member_count"], 3);
    // 来源集合之后被修改、删除都不影响
    let (st, _) = s
        .post(
            "/api/collections/{collection_id}/members/remove",
            &format!("/api/collections/{coll}/members/remove"),
            json!({"selection": {"kind": "ids", "ids": &ids[..1]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = s
        .json(
            Method::DELETE,
            "/api/collections/{collection_id}",
            &format!("/api/collections/{coll}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(dataset_view(s, &ds).await["member_count"], 3);
    // 当前筛选（含 except）与当前选择
    let (st, d2) = s
        .post(
            DATASETS,
            DATASETS,
            json!({"name": "from filter", "selection": {"kind": "filter", "filter": {"has_tags": true}, "except": [ids[1]]}}),
        )
        .await;
    assert_eq!(
        (st, d2["member_count"].as_u64()),
        (StatusCode::CREATED, Some(1))
    );
    let ds3 = dataset(s, "from selection", &ids).await;
    assert_eq!(dataset_view(s, &ds3).await["member_count"], 4);
    // AssetFilter.dataset_id 与 has_*（漏斗跳转）
    let members = |f: Value| async move {
        let mut v: Vec<String> = s
            .assets(f)
            .await
            .iter()
            .map(|a| a["asset_id"].as_str().unwrap().to_string())
            .collect();
        v.sort();
        v
    };
    assert_eq!(members(json!({"dataset_id": ds})).await, ids[..3].to_vec());
    assert_eq!(
        members(json!({"dataset_id": ds, "has_tags": false})).await,
        vec![ids[2].clone()]
    );
    assert_eq!(
        members(json!({"dataset_id": ds, "has_rating": true})).await,
        vec![ids[0].clone()]
    );
    assert_eq!(
        members(json!({"dataset_id": ds, "has_nl": true, "has_items": false})).await,
        Vec::<String>::new()
    );
    assert_eq!(
        members(json!({"dataset_id": MISSING})).await,
        Vec::<String>::new()
    );
    let (st, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {"dataset_id": ds, "has_tags": true}}),
        )
        .await;
    assert_eq!((st, page["total"].as_u64()), (StatusCode::OK, Some(2)));
    // 加入（只加入 active 的，已是成员的不计）与移除
    let (st, c) = s
        .post(
            MEMBERS_ADD,
            &format!("/api/datasets/{ds}/members/add"),
            json!({"selection": {"kind": "ids", "ids": &ids}}),
        )
        .await;
    assert_eq!((st, c["count"].as_u64()), (StatusCode::OK, Some(1)));
    let (st, c) = s
        .post(
            MEMBERS_REMOVE,
            &format!("/api/datasets/{ds}/members/remove"),
            json!({"selection": {"kind": "ids", "ids": [ids[3]]}}),
        )
        .await;
    assert_eq!((st, c["count"].as_u64()), (StatusCode::OK, Some(1)));
    // 回收站中的成员：留在列表中、不计入漏斗与新的构建；恢复后回来
    trash(s, &[&ids[1]]).await;
    let d = dataset_view(s, &ds).await;
    assert_eq!(
        (
            d["member_count"].as_u64(),
            d["trashed_member_count"].as_u64()
        ),
        (Some(2), Some(1))
    );
    let p = tags_profile(s).await;
    target(s, &ds, "tags", &p, json!({})).await;
    let (st, f) = s.get(FUNNEL, &format!("/api/datasets/{ds}/funnel")).await;
    assert_eq!(
        (
            st,
            f["members"].as_u64(),
            f["targets"][0]["admitted"].as_u64()
        ),
        (StatusCode::OK, Some(2), Some(1))
    );
    let b = build(s, &ds, json!({})).await;
    assert_eq!(b["member_count"], 2);
    // 回收站中的成员用 status=trashed 的筛选移除
    let (st, c) = s
        .post(
            MEMBERS_REMOVE,
            &format!("/api/datasets/{ds}/members/remove"),
            json!({"selection": {"kind": "filter", "filter": {"dataset_id": ds, "status": "trashed"}}}),
        )
        .await;
    assert_eq!((st, c["count"].as_u64()), (StatusCode::OK, Some(1)));
    let d = dataset_view(s, &ds).await;
    assert_eq!(
        (
            d["member_count"].as_u64(),
            d["trashed_member_count"].as_u64()
        ),
        (Some(2), Some(0))
    );

    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 快照与回收站（B5、§3.4.9）：快照冻结修订后再编辑基准不影响该构建；构建之后才移入回收站的资源照常编译；清空
/// 回收站后条目标为已清除、成员行删除、产物可读（purged、标题为空）、对比列出 removed；同一文件再导入不接到旧条目上。
/// 删除构建、目标与数据集后 blob 回收正确（被其它对象引用的保留，`assert_counts_consistent` 核对没有孤立的 blob，
/// 外键保证没有缺失的）。
#[tokio::test]
async fn snapshots_trash_purge_and_deletion() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = import(s, "p", 3, 7).await;
    for id in &ids {
        commit(s, id, "verify", &["1girl", "long_hair"], None).await;
    }
    let p = tags_profile(s).await;
    let ds = dataset(s, "回收站", &ids).await;
    let t = target(s, &ds, "tags", &p, json!({})).await;
    let (st, b1) = s
        .post(BUILDS, &format!("/api/datasets/{ds}/builds"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CREATED, "{b1}");
    let b1_id = b1["build_id"].as_str().unwrap().to_string();
    // 构建之后编辑基准、移入回收站：快照已冻结，照常编译
    commit(s, &ids[0], "verify", &["1girl"], None).await;
    trash(s, &[&ids[1]]).await;
    let b1 = wait_build(s, &b1_id).await;
    let run1 = run(&b1, "tags")["run_id"].as_str().unwrap().to_string();
    let t1 = texts(s, &run1).await;
    assert!(
        t1.values()
            .all(|t| t.as_deref() == Some("1girl, long hair")),
        "{t1:?}"
    );
    // 清空回收站：快照条目标为 purged，成员行删除，产物仍可读
    let purged_id = &ids[1];
    let bytes = std::fs::read(s.data_dir.join(format!(
        "cas/{}/{}/{purged_id}",
        &purged_id[..2],
        &purged_id[2..4]
    )))
    .unwrap();
    empty_trash(s).await;
    let b1 = get_build(s, &b1_id).await;
    assert_eq!(
        (b1["member_count"].as_u64(), b1["purged_count"].as_u64()),
        (Some(3), Some(1))
    );
    let purged = output(s, &run1, &ids[1]).await;
    assert_eq!(
        (purged["purged"].as_bool(), purged["title"].as_str()),
        (Some(true), Some(""))
    );
    assert_eq!(purged["text"], "1girl, long hair");
    assert_eq!(dataset_view(s, &ds).await["member_count"], 2);
    // 第二个构建：成员减少、修订变化
    let b2 = build(s, &ds, json!({})).await;
    let b2_id = b2["build_id"].as_str().unwrap().to_string();
    let (st, c) = s
        .get(COMPARE, &format!("/api/builds/{b2_id}/compare"))
        .await;
    assert_eq!(st, StatusCode::OK, "{c}");
    assert_eq!(
        c["members"],
        json!({"added": 0, "removed": 1, "revised": 1, "unchanged": 1})
    );
    let (st, changes) = s
        .get(
            COMPARE_MEMBERS,
            &format!("/api/builds/{b2_id}/compare/members?limit=1"),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{changes}");
    let mut all = changes["items"].as_array().unwrap().clone();
    let cursor = changes["next_cursor"].as_str().unwrap().to_string();
    let (_, rest) = s
        .get(
            COMPARE_MEMBERS,
            &format!("/api/builds/{b2_id}/compare/members?cursor={cursor}"),
        )
        .await;
    all.extend(rest["items"].as_array().unwrap().iter().cloned());
    let kinds: BTreeMap<String, (String, bool)> = all
        .iter()
        .map(|m| {
            (
                m["asset_id"].as_str().unwrap().to_string(),
                (
                    m["change"].as_str().unwrap().to_string(),
                    m["purged"].as_bool().unwrap(),
                ),
            )
        })
        .collect();
    assert_eq!(kinds[&ids[0]], ("revised".to_string(), false));
    assert_eq!(kinds[&ids[1]], ("removed".to_string(), true));
    let (_, only) = s
        .get(
            COMPARE_MEMBERS,
            &format!("/api/builds/{b2_id}/compare/members?change=removed"),
        )
        .await;
    assert_eq!(only["items"].as_array().unwrap().len(), 1);
    // 同一个文件再导入：得到同一个 asset_id，但不接到旧的快照条目与成员关系上
    write(&s.import_root.join("again/01.png"), &bytes);
    let job = s.import_dir(&s.import_root.join("again")).await;
    assert_eq!(job["result"]["added"], 1, "{job}");
    assert_eq!(get_build(s, &b1_id).await["purged_count"], 1);
    assert!(output(s, &run1, &ids[1]).await["purged"].as_bool().unwrap());
    assert_eq!(dataset_view(s, &ds).await["member_count"], 2);

    // 删除构建：运行、产物与快照一并删除，seq 不复用；修补保留（run_id 改为 null），按此后最近一次的运行（run1，
    // 基准修改之前）重新判断过期
    let run2 = run(&b2, "tags")["run_id"].as_str().unwrap().to_string();
    let (st, e) = put_patch(s, &t, &ids[0], &run1, "patched").await;
    assert_eq!(
        (st, e["error"]["details"]["run_id"].as_str()),
        (StatusCode::CONFLICT, Some(run2.as_str())),
        "较早的构建对修补只读"
    );
    let (st, _) = put_patch(s, &t, &ids[0], &run2, "patched").await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = s
        .json(Method::DELETE, BUILD, &format!("/api/builds/{b2_id}"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = s
        .get(OUTPUT, &format!("/api/runs/{run2}/outputs/{}", ids[0]))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, list) = s.get(PATCHES, &format!("/api/targets/{t}/patches")).await;
    assert_eq!(
        (
            st,
            list["items"][0]["run_id"].clone(),
            list["items"][0]["stale"].as_bool()
        ),
        (StatusCode::OK, Value::Null, Some(true))
    );
    assert_eq!(issues_of(s, "patch_stale", "open").await.len(), 1);
    let b3 = build(s, &ds, json!({})).await;
    assert_eq!(b3["seq"], 3);
    // 另一个数据集共享同样的文档（blob 被两边引用）：删除第一个数据集后第二个仍可读
    let ds2 = dataset(s, "共享", &ids[..1]).await;
    target(s, &ds2, "tags", &p, json!({})).await;
    let other = build(s, &ds2, json!({})).await;
    let other_run = run(&other, "tags")["run_id"].as_str().unwrap().to_string();
    assert_eq!(
        other["runs"][0]["stats"]["cache_hits"], 1,
        "缓存跨数据集共享"
    );
    let (st, _) = s
        .json(
            Method::DELETE,
            DATASET,
            &format!("/api/datasets/{ds}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = s.get(DATASET, &format!("/api/datasets/{ds}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert_eq!(output(s, &other_run, &ids[0]).await["text"], "1girl");

    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

fn files_under(root: &std::path::Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(dir) = stack.pop() {
        for e in std::fs::read_dir(&dir).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                let rel = p
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .replace('\\', "/");
                out.insert(rel, std::fs::read(&p).unwrap());
            }
        }
    }
    out
}

/// 导出到服务器目录（B9）：folder（子目录、扩展名、caption 的内容与编码）与 jsonl（metadata.jsonl 在最后写出、
/// 不含图片）；修补的产物导出修补文本；清除过的资源跳过；导出根目录之外与符号链接逃逸 403、非空目录 409、运行
/// 未完成 409；导出记录随任务变化。
#[tokio::test]
async fn exports_to_server_directories() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = import(s, "e", 3, 11).await;
    commit(s, &ids[0], "verify", &["1girl", "long_hair", "雨"], None).await;
    commit(s, &ids[1], "verify", &["solo"], None).await;
    commit(s, &ids[2], "verify", &["smile"], None).await;
    let p = tags_profile(s).await;
    let ds = dataset(s, "导出", &ids).await;
    let t = target(s, &ds, "tags", &p, json!({})).await;
    let b = build(s, &ds, json!({})).await;
    let run_id = run(&b, "tags")["run_id"].as_str().unwrap().to_string();
    let (st, _) = put_patch(s, &t, &ids[1], &run_id, "solo, 手写").await;
    assert_eq!(st, StatusCode::OK);
    trash(s, &[&ids[2]]).await;
    empty_trash(s).await;

    let (st, roots) = s.get(EXPORT_ROOTS, EXPORT_ROOTS).await;
    assert_eq!(st, StatusCode::OK);
    let data_exports = roots["roots"][0]["path"].as_str().unwrap().to_string();
    assert!(data_exports.ends_with("exports"), "{roots}");
    assert_eq!(
        roots["roots"][1]["path"],
        s.export_root.to_string_lossy().as_ref()
    );

    let run_ref = run_id.as_str();
    let export = |path: String, spec: Value| async move {
        let mut body = json!({"path": path});
        if !spec.is_null() {
            body["export"] = spec;
        }
        s.post(
            EXPORTS_CREATE,
            &format!("/api/runs/{run_ref}/exports"),
            body,
        )
        .await
    };
    // folder：子目录（按下载文件名规则清理）、.caption 扩展名
    let dir = std::path::Path::new(&data_exports).join("kohya");
    let (st, rec) = export(
        dir.to_string_lossy().into_owned(),
        json!({"exporter": "builtin:folder", "subdir": "10_alice", "caption_extension": ".caption"}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{rec}");
    let job = s.wait_job(rec["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "export", "exported": 2, "skipped": 1, "failed": 0}),
        "{job}"
    );
    let (st, rec) = s
        .get(
            EXPORT,
            &format!("/api/exports/{}", rec["export_id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        (
            rec["status"].as_str(),
            rec["exported"].as_u64(),
            rec["skipped"].as_u64()
        ),
        (Some("done"), Some(2), Some(1))
    );
    let files = files_under(&dir);
    let (a0, a1) = (&ids[0], &ids[1]);
    assert_eq!(
        files.keys().cloned().collect::<Vec<_>>(),
        vec![
            format!("10_alice/{a0}.caption"),
            format!("10_alice/{a0}.png"),
            format!("10_alice/{a1}.caption"),
            format!("10_alice/{a1}.png"),
        ]
    );
    assert_eq!(
        files[&format!("10_alice/{a0}.caption")],
        "1girl, long hair, 雨".as_bytes(),
        "UTF-8，无 BOM，末尾不加换行"
    );
    assert_eq!(
        files[&format!("10_alice/{a1}.caption")],
        "solo, 手写".as_bytes(),
        "修补的文本"
    );
    assert_eq!(
        files[&format!("10_alice/{a0}.png")],
        std::fs::read(
            s.data_dir
                .join(format!("cas/{}/{}/{a0}", &a0[..2], &a0[2..4]))
        )
        .unwrap(),
        "图片原样复制"
    );
    // jsonl：只写 metadata.jsonl
    let jdir = s.export_root.join("hf/train");
    let (st, rec) = export(
        jdir.to_string_lossy().into_owned(),
        json!({"exporter": "builtin:jsonl", "include_images": false}),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{rec}");
    s.wait_job(rec["job_id"].as_str().unwrap()).await;
    let files = files_under(&jdir);
    assert_eq!(
        files.keys().cloned().collect::<Vec<_>>(),
        vec!["metadata.jsonl".to_string()]
    );
    assert_eq!(
        String::from_utf8(files["metadata.jsonl"].clone()).unwrap(),
        format!(
            "{{\"file_name\":\"{a0}.png\",\"text\":\"1girl, long hair, 雨\"}}\n{{\"file_name\":\"{a1}.png\",\"text\":\"solo, 手写\"}}\n"
        )
    );
    // 默认取目标上的设置（builtin:folder，.txt，含图片）
    let ddir = std::path::Path::new(&data_exports).join("default");
    let (st, rec) = export(ddir.to_string_lossy().into_owned(), Value::Null).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{rec}");
    assert_eq!(
        rec["export"],
        json!({"exporter": "builtin:folder", "subdir": null, "caption_extension": ".txt", "include_images": true})
    );
    s.wait_job(rec["job_id"].as_str().unwrap()).await;
    assert_eq!(files_under(&ddir).len(), 4);
    // 路径检查：根目录之外 403；非空目录 409；相对路径 400
    let (st, e) = export(
        s.outside.join("x").to_string_lossy().into_owned(),
        Value::Null,
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("path_not_allowed"))
    );
    let (st, e) = export(ddir.to_string_lossy().into_owned(), Value::Null).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    let (st, _) = export("relative/x".into(), Value::Null).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    if try_symlink(&s.outside, &s.export_root.join("escape")) {
        let (st, e) = export(
            s.export_root
                .join("escape/new")
                .to_string_lossy()
                .into_owned(),
            Value::Null,
        )
        .await;
        assert_eq!(
            (st, e["error"]["code"].as_str()),
            (StatusCode::FORBIDDEN, Some("path_not_allowed")),
            "符号链接逃逸"
        );
    }
    // 导出记录列表（按数据集）
    let (st, list) = s
        .get(EXPORTS, &format!("/api/exports?dataset_id={ds}"))
        .await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 3)
    );
    assert!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r["status"] == "done")
    );

    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

fn types(events: &[Value]) -> Vec<String> {
    events
        .iter()
        .map(|e| e["type"].as_str().unwrap().to_string())
        .collect()
}

fn has(events: &[Value], ty: &str) -> bool {
    events.iter().any(|e| e["type"] == ty)
}

async fn drain(ev: &mut Events) -> Vec<Value> {
    let mut out = Vec::new();
    while let Some(e) = ev.next(QUIET).await {
        out.push(e);
    }
    out
}

/// 事件（B10，§3.4.11 每一行）。
#[tokio::test]
async fn events_for_every_m3_change() {
    let mut server = TestServer::start_with(Options {
        batch_interval: Some(Duration::from_millis(100)),
        ..Options::default()
    })
    .await;
    let s = &server;
    let ids = import(s, "ev", 2, 21).await;
    for id in &ids {
        commit(s, id, "verify", &["1girl"], None).await;
    }
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    drain(&mut ev).await;

    // profile 新建
    let p = tags_profile(s).await;
    let e = drain(&mut ev).await;
    assert!(
        e.iter()
            .any(|x| x["type"] == "profiles.changed" && x["profile_ids"] == json!([p])),
        "{e:?}"
    );
    // 数据集与目标新建：datasets.changed；目标引用的 profile 另有 profiles.changed（被引用数变化，764ac14）
    let ds = dataset(s, "事件", &ids).await;
    let t = target(s, &ds, "tags", &p, json!({})).await;
    let e = drain(&mut ev).await;
    assert!(
        e.iter()
            .filter(|x| x["type"] == "datasets.changed")
            .all(|x| x["dataset_ids"] == json!([ds])),
        "{e:?}"
    );
    assert!(has(&e, "datasets.changed"));
    assert!(
        e.iter()
            .any(|x| x["type"] == "profiles.changed" && x["profile_ids"] == json!([p])),
        "{e:?}"
    );
    // 目标改为其它 profile：两个 profile 都收到
    let p2 = profile(s, "tags b", config(json!({}))).await["profile_id"]
        .as_str()
        .unwrap()
        .to_string();
    drain(&mut ev).await;
    let (st, _) = s
        .json(
            Method::PATCH,
            TARGET,
            &format!("/api/targets/{t}"),
            Some(json!({"profile_id": p2})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let e = drain(&mut ev).await;
    let mut ids_of: Vec<String> = e
        .iter()
        .filter(|x| x["type"] == "profiles.changed")
        .flat_map(|x| x["profile_ids"].as_array().unwrap().clone())
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    ids_of.sort();
    let mut want = vec![p.clone(), p2.clone()];
    want.sort();
    assert_eq!(ids_of, want, "{e:?}");
    let (st, _) = s
        .json(
            Method::PATCH,
            TARGET,
            &format!("/api/targets/{t}"),
            Some(json!({"profile_id": p})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    drain(&mut ev).await;
    // profile 改名与新版本：引用它的数据集另有 datasets.changed
    let (st, _) = s
        .json(
            Method::PATCH,
            PROFILE,
            &format!("/api/profiles/{p}"),
            Some(json!({"name": "tags 2"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let e = drain(&mut ev).await;
    assert!(
        has(&e, "profiles.changed") && has(&e, "datasets.changed"),
        "{e:?}"
    );
    // 构建：datasets.changed（新建）、任务事件、编译中的 builds.changed
    let b = build(s, &ds, json!({})).await;
    let b_id = b["build_id"].as_str().unwrap().to_string();
    let e = drain(&mut ev).await;
    assert!(
        e.iter().any(|x| x["type"] == "builds.changed"
            && x["dataset_id"] == ds.as_str()
            && x["build_ids"] == json!([b_id])),
        "{:?}",
        types(&e)
    );
    assert!(has(&e, "job.updated") && has(&e, "datasets.changed"));
    // 构建修改
    let (st, _) = s
        .json(
            Method::PATCH,
            BUILD,
            &format!("/api/builds/{b_id}"),
            Some(json!({"label": "v1"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(has(&drain(&mut ev).await, "datasets.changed"));
    // 修补写入：builds.changed、datasets.changed
    let run_id = run(&b, "tags")["run_id"].as_str().unwrap().to_string();
    let (st, _) = put_patch(s, &t, &ids[0], &run_id, "x").await;
    assert_eq!(st, StatusCode::OK);
    let e = drain(&mut ev).await;
    assert!(
        has(&e, "builds.changed") && has(&e, "datasets.changed"),
        "{:?}",
        types(&e)
    );
    assert!(!has(&e, "issues.changed"), "问题没有变化");
    // 编译中 patch_stale 变化：issues.changed
    commit(s, &ids[0], "verify", &["1girl", "solo"], None).await;
    drain(&mut ev).await;
    let b2 = build(s, &ds, json!({})).await;
    let e = drain(&mut ev).await;
    assert!(
        has(&e, "issues.changed") && has(&e, "builds.changed"),
        "{:?}",
        types(&e)
    );
    // rebase：builds.changed、datasets.changed、issues.changed（问题解决）
    let run2 = run(&b2, "tags")["run_id"].as_str().unwrap().to_string();
    let (st, _) = s
        .post(
            REBASE,
            &format!("/api/targets/{t}/patches/{}/rebase", ids[0]),
            json!({"run_id": run2}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let e = drain(&mut ev).await;
    assert!(
        has(&e, "builds.changed") && has(&e, "datasets.changed") && has(&e, "issues.changed"),
        "{:?}",
        types(&e)
    );
    // 丢弃
    let (st, _) = s
        .json(
            Method::DELETE,
            PATCH,
            &format!("/api/targets/{t}/patches/{}", ids[0]),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let e = drain(&mut ev).await;
    assert!(
        has(&e, "builds.changed") && has(&e, "datasets.changed"),
        "{:?}",
        types(&e)
    );
    // 导出记录新建与状态改变：datasets.changed（进度只经 job.updated，764ac14；app 的
    // export_progress_only_pushes_job_events 核对每一步不推送）
    let path = s.export_root.join("ev");
    let (st, rec) = s
        .post(
            EXPORTS_CREATE,
            &format!("/api/runs/{run2}/exports"),
            json!({"path": path.to_string_lossy()}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{rec}");
    s.wait_job(rec["job_id"].as_str().unwrap()).await;
    assert!(has(&drain(&mut ev).await, "datasets.changed"));
    // 成员进出回收站、被清除：datasets.changed
    trash(s, &[&ids[1]]).await;
    let e = drain(&mut ev).await;
    assert!(
        e.iter()
            .any(|x| x["type"] == "datasets.changed" && x["dataset_ids"] == json!([ds])),
        "{:?}",
        types(&e)
    );
    empty_trash(s).await;
    let e = drain(&mut ev).await;
    assert!(
        e.iter()
            .any(|x| x["type"] == "datasets.changed" && x["dataset_ids"] == json!([ds])),
        "{:?}",
        types(&e)
    );
    // 已经不是成员、但在构建的快照中：移入回收站不推送；被清除时推送给快照所属的数据集（purged_count 变化）
    let (st, _) = s
        .post(
            MEMBERS_REMOVE,
            &format!("/api/datasets/{ds}/members/remove"),
            json!({"selection": {"kind": "ids", "ids": [ids[0]]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    drain(&mut ev).await;
    trash(s, &[&ids[0]]).await;
    let e = drain(&mut ev).await;
    assert!(!has(&e, "datasets.changed"), "{e:?}");
    empty_trash(s).await;
    let e = drain(&mut ev).await;
    assert!(
        e.iter()
            .any(|x| x["type"] == "datasets.changed" && x["dataset_ids"] == json!([ds])),
        "{:?}",
        types(&e)
    );
    assert_eq!(get_build(s, &b_id).await["purged_count"], 2);
    // 词表、实体变化不推送数据集事件
    let term_id = term(s, "standalone", "general").await;
    patch_term(s, term_id, json!({"category": "meta"})).await;
    let e = drain(&mut ev).await;
    assert!(
        !has(&e, "datasets.changed") && !has(&e, "builds.changed"),
        "{:?}",
        types(&e)
    );
    // 删除构建、目标、数据集与 profile
    let (st, _) = s
        .json(Method::DELETE, BUILD, &format!("/api/builds/{b_id}"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(has(&drain(&mut ev).await, "datasets.changed"));
    let (st, _) = s
        .json(Method::DELETE, TARGET, &format!("/api/targets/{t}"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let e = drain(&mut ev).await;
    assert!(has(&e, "datasets.changed"));
    assert!(
        e.iter()
            .any(|x| x["type"] == "profiles.changed" && x["profile_ids"] == json!([p])),
        "删除目标：{e:?}"
    );
    let (st, _) = s
        .json(
            Method::DELETE,
            DATASET,
            &format!("/api/datasets/{ds}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(has(&drain(&mut ev).await, "datasets.changed"));
    let (st, _) = s
        .json(Method::DELETE, PROFILE, &format!("/api/profiles/{p}"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(has(&drain(&mut ev).await, "profiles.changed"));

    drop(ev);
    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 漏斗（B8）：每个计数与 `AssetFilter`（dataset_id、review_states、ratings、has_*）的结果一致，也与编译的跳过与
/// 警告计数一致；回收站中的成员不计入。
#[tokio::test]
async fn funnel_matches_asset_filters_and_compilation() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = import(s, "f", 7, 31).await;
    let content = |tags: &[&str], rating: Option<&str>, nl: Option<&str>| json!({"tags": tags, "nl": nl, "rating": rating, "items": []});
    commit_content(
        s,
        &ids[0],
        "verify",
        content(&["1girl"], Some("general"), Some("a girl")),
    )
    .await;
    commit_content(
        s,
        &ids[1],
        "verify",
        content(&["1girl"], Some("explicit"), Some("a girl")),
    )
    .await;
    commit_content(
        s,
        &ids[2],
        "save_draft",
        content(&["smile"], Some("general"), Some("smiling")),
    )
    .await;
    commit_content(
        s,
        &ids[3],
        "save_draft",
        content(&["smile"], Some("general"), None),
    )
    .await;
    commit_content(
        s,
        &ids[4],
        "verify",
        content(&[], Some("general"), Some("nothing")),
    )
    .await;
    // ids[5] 没有标注（empty）；ids[6] 进回收站
    let ds = dataset(s, "漏斗", &ids).await;
    trash(s, &[&ids[6]]).await;
    let strict = profile(
        s,
        "strict",
        config(json!({"admission": {"review_states": ["empty", "draft", "verified"], "ratings": ["general"], "require": ["tags", "nl"]}})),
    )
    .await["profile_id"]
        .as_str()
        .unwrap()
        .to_string();
    let open = profile(
        s,
        "open",
        config(json!({"admission": {"review_states": ["empty", "draft", "derived", "sampled", "verified"], "require": []}})),
    )
    .await["profile_id"]
        .as_str()
        .unwrap()
        .to_string();
    let t1 = target(s, &ds, "strict", &strict, json!({})).await;
    let t2 = target(s, &ds, "open", &open, json!({})).await;
    let (st, f) = s.get(FUNNEL, &format!("/api/datasets/{ds}/funnel")).await;
    assert_eq!(st, StatusCode::OK, "{f}");
    let total = |filter: Value| async move {
        let (st, page) = s
            .post(
                "/api/assets/query",
                "/api/assets/query",
                json!({"filter": filter, "limit": 1}),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{page}");
        page["total"].as_u64().unwrap()
    };
    let funnel = |t: &str| {
        f["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|x| x["target_id"] == t)
            .unwrap()
            .clone()
    };
    assert_eq!(
        f["members"].as_u64().unwrap(),
        total(json!({"dataset_id": ds})).await
    );
    assert_eq!(f["members"], 6);
    let states = json!(["empty", "draft", "verified"]);
    let f1 = funnel(&t1);
    let expect1 = [
        ("state_ok", total(json!({"dataset_id": ds, "review_states": states})).await),
        ("rating_ok", total(json!({"dataset_id": ds, "review_states": states, "ratings": ["general"]})).await),
        (
            "admitted",
            total(json!({"dataset_id": ds, "review_states": states, "ratings": ["general"], "has_tags": true, "has_nl": true})).await,
        ),
        (
            "unreviewed",
            total(json!({"dataset_id": ds, "review_states": ["draft"], "ratings": ["general"], "has_tags": true, "has_nl": true})).await,
        ),
        ("unannotated", 0),
    ];
    for (k, v) in expect1 {
        assert_eq!(f1[k].as_u64(), Some(v), "strict {k}: {f1}");
    }
    assert_eq!(
        (
            f1["state_ok"].as_u64(),
            f1["rating_ok"].as_u64(),
            f1["admitted"].as_u64()
        ),
        (Some(6), Some(4), Some(2)),
        "回收站中的成员不计入"
    );
    let f2 = funnel(&t2);
    assert_eq!(
        (
            f2["state_ok"].as_u64(),
            f2["rating_ok"].as_u64(),
            f2["admitted"].as_u64()
        ),
        (Some(6), Some(6), Some(6))
    );
    assert_eq!(
        f2["unannotated"].as_u64().unwrap(),
        total(json!({"dataset_id": ds, "review_states": ["empty"]})).await
    );
    assert_eq!(
        f2["unreviewed"].as_u64().unwrap(),
        total(json!({"dataset_id": ds, "review_states": ["draft", "derived"]})).await
    );
    // 与编译一致
    let b = build(s, &ds, json!({})).await;
    let r1 = &run(&b, "strict")["stats"];
    let n = |v: &Value| v.as_u64().unwrap();
    assert_eq!(n(&r1["members"]), n(&f["members"]));
    assert_eq!(
        n(&r1["skipped"]["review_state"]),
        n(&f["members"]) - n(&f1["state_ok"])
    );
    assert_eq!(
        n(&r1["skipped"]["rating"]),
        n(&f1["state_ok"]) - n(&f1["rating_ok"])
    );
    assert_eq!(
        n(&r1["skipped"]["missing_tags"]) + n(&r1["skipped"]["missing_nl"]),
        n(&f1["rating_ok"]) - n(&f1["admitted"])
    );
    assert_eq!(n(&r1["ok"]), n(&f1["admitted"]));
    assert_eq!(n(&r1["warnings"]["unreviewed"]), n(&f1["unreviewed"]));
    let r2 = &run(&b, "open")["stats"];
    // require 不含 tags：没有 tags 的两个成员（ids[4]、ids[5]）照常输出、带 empty_content 警告
    assert_eq!(n(&r2["ok"]), n(&f2["admitted"]));
    assert_eq!(n(&r2["skipped"]["empty_output"]), 0);
    assert_eq!(n(&r2["warnings"]["empty_content"]), 2);
    assert_eq!(n(&r2["warnings"]["unreviewed"]), n(&f2["unreviewed"]));
    assert_eq!(n(&r2["warnings"]["unannotated"]), n(&f2["unannotated"]));

    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}

/// 修补（§8.1 第 21、22 条，评审第 1 条，真实 SQLite）：同一运行上重写修补不留下孤立的文本（`assert_counts_consistent`
/// 核对没有不被引用的 blob）；丢弃时最近一次运行的产物回到编译结果，更早的运行保持历史；清除资源时修补记录删除、
/// patch_stale 问题由系统解决、产物中的修补文本保留，同一文件再导入不继承修补。
#[tokio::test]
async fn patches_on_rewrite_discard_and_purge() {
    let mut server = TestServer::start().await;
    let s = &server;
    let ids = import(s, "pp", 2, 41).await;
    for id in &ids {
        commit(s, id, "verify", &["1girl", "smile"], None).await;
    }
    let p = tags_profile(s).await;
    let ds = dataset(s, "修补的生命周期", &ids).await;
    let t = target(s, &ds, "tags", &p, json!({})).await;
    let b1 = build(s, &ds, json!({})).await;
    let run1 = run(&b1, "tags")["run_id"].as_str().unwrap().to_string();
    for text in ["one", "two", "three"] {
        let (st, _) = put_patch(s, &t, &ids[0], &run1, text).await;
        assert_eq!(st, StatusCode::OK);
    }
    assert_eq!(output(s, &run1, &ids[0]).await["text"], "three");
    let b2 = build(s, &ds, json!({})).await;
    let run2 = run(&b2, "tags")["run_id"].as_str().unwrap().to_string();
    assert_eq!(output(s, &run2, &ids[0]).await["status"], "patched");
    let (st, _) = s
        .json(
            Method::DELETE,
            PATCH,
            &format!("/api/targets/{t}/patches/{}", ids[0]),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let latest = output(s, &run2, &ids[0]).await;
    assert_eq!(
        (
            latest["status"].as_str(),
            latest["patch"].as_str(),
            latest["text"].as_str()
        ),
        (Some("ok"), Some("none"), Some("1girl, smile")),
        "最近一次的运行回到编译结果"
    );
    let history = output(s, &run1, &ids[0]).await;
    assert_eq!(
        (history["status"].as_str(), history["text"].as_str()),
        (Some("patched"), Some("three")),
        "更早的运行保持历史"
    );
    // 清除：修补在过期中（问题打开）
    let (st, _) = put_patch(s, &t, &ids[1], &run2, "mine").await;
    assert_eq!(st, StatusCode::OK);
    commit(s, &ids[1], "verify", &["1girl"], None).await;
    let b3 = build(s, &ds, json!({})).await;
    let run3 = run(&b3, "tags")["run_id"].as_str().unwrap().to_string();
    assert_eq!(issues_of(s, "patch_stale", "open").await.len(), 1);
    let id1 = &ids[1];
    let bytes = std::fs::read(
        s.data_dir
            .join(format!("cas/{}/{}/{id1}", &id1[..2], &id1[2..4])),
    )
    .unwrap();
    trash(s, &[id1]).await;
    empty_trash(s).await;
    let (st, list) = s.get(PATCHES, &format!("/api/targets/{t}/patches")).await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0),
        "修补记录删除"
    );
    assert!(issues_of(s, "patch_stale", "open").await.is_empty());
    let resolved = issues_of(s, "patch_stale", "resolved").await;
    assert_eq!(
        (resolved.len(), resolved[0]["resolved_by"].as_str()),
        (1, Some("system"))
    );
    let kept = output(s, &run2, id1).await;
    assert_eq!(
        (kept["purged"].as_bool(), kept["text"].as_str()),
        (Some(true), Some("mine")),
        "产物中的修补文本保留"
    );
    let stale = output(s, &run3, id1).await;
    assert_eq!(
        (stale["purged"].as_bool(), stale["patch"].as_str()),
        (Some(true), Some("none")),
        "修补在其中过期的产物改为 none"
    );
    // 同一文件再导入：不继承修补
    write(&s.import_root.join("pp-again/01.png"), &bytes);
    let job = s.import_dir(&s.import_root.join("pp-again")).await;
    assert_eq!(job["result"]["added"], 1, "{job}");
    let (_, list) = s.get(PATCHES, &format!("/api/targets/{t}/patches")).await;
    assert!(list["items"].as_array().unwrap().is_empty());

    server.stop().await;
    assert_counts_consistent(&server.data_dir);
}
