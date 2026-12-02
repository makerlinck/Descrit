//! 契约测试：每个接口至少一个成功响应和一个错误响应，响应体都按 contracts/openapi.yaml 校验。
//! 另含鉴权与 Host 校验。

mod common;

use common::*;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const MISSING_ASSET: &str = "0000000000000000000000000000000000000000000000000000000000000000";
const MISSING_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

async fn seed_two(s: &TestServer) -> (String, String) {
    write(&s.import_root.join("seed/a.png"), &png(40, 20, 1));
    write(&s.import_root.join("seed/b.jpg"), &jpeg(30, 30, 2, None));
    let job = s.import_dir(&s.import_root.join("seed")).await;
    assert_eq!(job["result"]["added"], 2, "{job}");
    let assets = s.assets(json!({})).await;
    let id = |title: &str| {
        assets.iter().find(|a| a["title"] == title).unwrap()["asset_id"]
            .as_str()
            .unwrap()
            .to_string()
    };
    (id("a"), id("b"))
}

#[tokio::test]
async fn system_endpoints_and_auth() {
    let mut server = TestServer::start().await;
    let s = &server;

    // health：无需鉴权
    let (st, body) = s
        .send("/api/health", s.client.get(s.url("/api/health")))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(body["version"], env!("CARGO_PKG_VERSION"));

    // 非法 Host 在所有路由上返回 403
    for path in ["/api/health", "/api/meta", "/media/thumbs/x", "/"] {
        let res = s
            .client
            .get(s.url(path))
            .header("host", "evil.example")
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{path}");
        let body: Value = res.json().await.unwrap();
        contract().check_schema("Error", &body);
        assert_eq!(body["error"]["code"], "forbidden");
    }
    // 配置中的 allowed_hosts 可以访问
    let res = s
        .client
        .get(s.url("/api/health"))
        .header("host", "descrit.test:8080")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 未登录访问受保护接口返回 401
    let (st, body) = s.send("/api/meta", s.client.get(s.url("/api/meta"))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    assert_eq!(body["error"]["code"], "unauthorized");
    let (st, _) = s
        .send(
            "/api/meta",
            s.client.get(s.url("/api/meta")).bearer_auth("wrong-token"),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // 带 token 的 URL 登录：用 token 换取会话 cookie，之后用 cookie 访问
    let (st, _) = s
        .send(
            "/api/session",
            s.client
                .post(s.url("/api/session"))
                .json(&json!({"token": "nope"})),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = s
        .send(
            "/api/session",
            s.client
                .post(s.url("/api/session"))
                .json(&json!({"tok": TOKEN})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .send(
            "/api/session",
            s.client.post(s.url("/api/session")).body("not json"),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let res = s
        .client
        .post(s.url("/api/session"))
        .json(&json!({"token": TOKEN}))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    contract().check_response(&Method::POST, "/api/session", res.status(), None);
    let cookie = res.headers()["set-cookie"].to_str().unwrap().to_string();
    assert!(
        cookie.contains("HttpOnly") && cookie.contains("SameSite=Strict"),
        "{cookie}"
    );
    let session = cookie.split(';').next().unwrap().to_string();
    let (st, meta) = s
        .send(
            "/api/meta",
            s.client.get(s.url("/api/meta")).header("cookie", &session),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(meta["mode"], "server");
    assert_eq!(meta["limits"]["max_selection_ids"], 10000);
    assert_eq!(
        meta["library_path"],
        dunce::canonicalize(&s.data_dir).unwrap().to_str().unwrap()
    );

    // 注销：幂等
    let res = s
        .client
        .delete(s.url("/api/session"))
        .header("cookie", &session)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert!(
        res.headers()["set-cookie"]
            .to_str()
            .unwrap()
            .contains("Max-Age=0")
    );
    contract().check_response(&Method::DELETE, "/api/session", res.status(), None);
    let res = s.client.delete(s.url("/api/session")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    let (st, _) = s
        .send(
            "/api/meta",
            s.client.get(s.url("/api/meta")).header("cookie", &session),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED, "注销后会话失效");

    // 未知的 /api 路径
    let res = s.req(Method::GET, "/api/nope").send().await.unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    contract().check_schema("Error", &res.json::<Value>().await.unwrap());

    server.stop().await;
}

#[tokio::test]
async fn assets_and_trash() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (st, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!((st, stats["active"].as_u64()), (StatusCode::OK, Some(0)));
    let (st, _) = s
        .send(
            "/api/library/stats",
            s.client.get(s.url("/api/library/stats")),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let (a, b) = seed_two(s).await;

    // 查询与分页
    let (st, page) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {}, "limit": 1}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(page["total"], 2);
    let cursor = page["next_cursor"].as_str().unwrap();
    let (_, page2) = s
        .post(
            "/api/assets/query",
            "/api/assets/query",
            json!({"filter": {}, "limit": 1, "cursor": cursor}),
        )
        .await;
    assert_eq!(page2["items"].as_array().unwrap().len(), 1);
    assert!(page2["next_cursor"].is_null());
    for bad in [
        json!({"filter": {}, "limit": 0}),
        json!({"filter": {}, "sort": "random"}),
        json!({"filter": {"tags": ["x"]}}),
        json!({}),
        json!({"filter": {}, "cursor": "zz"}),
    ] {
        let (st, _) = s
            .post("/api/assets/query", "/api/assets/query", bad.clone())
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }

    // 详情与修改标题
    let (st, detail) = s
        .get("/api/assets/{asset_id}", &format!("/api/assets/{a}"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(detail["sources"][0]["importer"], "builtin:local");
    for missing in [MISSING_ASSET, "not-hex"] {
        let (st, _) = s
            .get("/api/assets/{asset_id}", &format!("/api/assets/{missing}"))
            .await;
        assert_eq!(st, StatusCode::NOT_FOUND);
    }
    let (st, detail) = s
        .json(
            Method::PATCH,
            "/api/assets/{asset_id}",
            &format!("/api/assets/{a}"),
            Some(json!({"title": "新"})),
        )
        .await;
    assert_eq!((st, detail["title"].as_str()), (StatusCode::OK, Some("新")));
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/assets/{asset_id}",
            &format!("/api/assets/{a}"),
            Some(json!({"title": ""})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/assets/{asset_id}",
            &format!("/api/assets/{MISSING_ASSET}"),
            Some(json!({"title": "x"})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 回收站
    let ids = |ids: &[&str]| json!({"selection": {"kind": "ids", "ids": ids}});
    let (st, r) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            ids(&[&a, MISSING_ASSET]),
        )
        .await;
    assert_eq!((st, r["count"].as_u64()), (StatusCode::OK, Some(1)));
    // 超过 Meta.limits.max_selection_ids（10000）
    let too_many: Vec<String> = (0..10_001u32).map(|i| format!("{i:064x}")).collect();
    for bad in [
        json!({"selection": {"kind": "ids", "ids": []}}),
        json!({"selection": {"kind": "ids", "ids": [&a, &a]}}),
        json!({"selection": {"kind": "everything"}}),
        json!({"selection": {"kind": "filter", "filter": {}, "extra": 1}}),
        json!({"selection": {"kind": "ids", "ids": &too_many}}),
        json!({"selection": {"kind": "filter", "filter": {}, "except": &too_many}}),
    ] {
        let (st, _) = s
            .post("/api/assets/trash", "/api/assets/trash", bad.clone())
            .await;
        assert_eq!(
            st,
            StatusCode::BAD_REQUEST,
            "selection {}",
            bad["selection"]["kind"]
        );
    }
    let ok: Vec<&str> = too_many[..10_000].iter().map(String::as_str).collect();
    let (st, r) = s
        .post(
            "/api/assets/restore",
            "/api/assets/restore",
            json!({"selection": {"kind": "ids", "ids": ok}}),
        )
        .await;
    assert_eq!(
        (st, r["count"].as_u64()),
        (StatusCode::OK, Some(0)),
        "恰好 10000 个可以"
    );
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(
        (stats["active"].as_u64(), stats["trashed"].as_u64()),
        (Some(1), Some(1))
    );
    let (_, detail) = s
        .get("/api/assets/{asset_id}", &format!("/api/assets/{a}"))
        .await;
    assert_eq!(detail["status"], "trashed");
    assert!(detail["trashed_at"].is_string());

    // 恢复：filter 选择（全选回收站，排除 b）
    let sel =
        json!({"selection": {"kind": "filter", "filter": {"status": "trashed"}, "except": [&b]}});
    let (st, r) = s
        .post("/api/assets/restore", "/api/assets/restore", sel)
        .await;
    assert_eq!((st, r["count"].as_u64()), (StatusCode::OK, Some(1)));
    let (st, _) = s
        .post(
            "/api/assets/restore",
            "/api/assets/restore",
            json!({"selection": {}}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    // 全选 active 后清空回收站
    let sel = json!({"selection": {"kind": "filter", "filter": {}}});
    let (_, r) = s.post("/api/assets/trash", "/api/assets/trash", sel).await;
    assert_eq!(r["count"], 2);
    let (st, job) = s
        .json(Method::POST, "/api/trash/empty", "/api/trash/empty", None)
        .await;
    assert_eq!(
        (st, job["kind"].as_str()),
        (StatusCode::ACCEPTED, Some("trash_purge"))
    );
    let (st, _) = s
        .send("/api/trash/empty", s.client.post(s.url("/api/trash/empty")))
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["result"], json!({"kind": "trash_purge", "purged": 2}));
    let (st, _) = s
        .get("/api/assets/{asset_id}", &format!("/api/assets/{a}"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(
        (stats["active"].as_u64(), stats["trashed"].as_u64()),
        (Some(0), Some(0))
    );
    let cas = s
        .data_dir
        .join("cas")
        .join(&a[0..2])
        .join(&a[2..4])
        .join(&a);
    assert!(!cas.exists(), "清空回收站删除 CAS 文件");
    assert!(
        !s.data_dir
            .join(format!("cache/thumbs/{a}_256.jpg"))
            .exists(),
        "清空回收站删除缩略图"
    );

    server.stop().await;
}

#[tokio::test]
async fn collections() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (a, b) = seed_two(s).await;
    let (st, list) = s.get("/api/collections", "/api/collections").await;
    assert_eq!(
        (st, list["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );
    let (st, _) = s
        .send("/api/collections", s.client.get(s.url("/api/collections")))
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let create = |body: Value| s.post("/api/collections", "/api/collections", body);
    let (st, root) = create(json!({"name": "根", "kind": "manual"})).await;
    assert_eq!(st, StatusCode::CREATED);
    let root_id = root["collection_id"].as_str().unwrap().to_string();
    let (st, child) = create(json!({"name": "子", "kind": "manual", "parent_id": &root_id})).await;
    assert_eq!(
        (st, child["parent_id"].as_str()),
        (StatusCode::CREATED, Some(root_id.as_str()))
    );
    let child_id = child["collection_id"].as_str().unwrap().to_string();
    let (st, smart) =
        create(json!({"name": "PNG", "kind": "smart", "filter": {"mime": ["image/png"]}})).await;
    assert_eq!(
        (st, smart["asset_count"].as_u64()),
        (StatusCode::CREATED, Some(1))
    );
    let smart_id = smart["collection_id"].as_str().unwrap().to_string();
    for bad in [
        json!({"name": "", "kind": "manual"}),
        json!({"name": "x", "kind": "smart"}),
        json!({"name": "x", "kind": "manual", "filter": {}}),
        json!({"name": "x", "kind": "folder"}),
    ] {
        let (st, _) = create(bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = create(json!({"name": "x", "kind": "manual", "parent_id": MISSING_ULID})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 修改
    let patch = |id: &str, body: Value| {
        let path = format!("/api/collections/{id}");
        async move {
            s.json(
                Method::PATCH,
                "/api/collections/{collection_id}",
                &path,
                Some(body),
            )
            .await
        }
    };
    let (st, renamed) = patch(&child_id, json!({"name": "改名"})).await;
    assert_eq!(
        (st, renamed["name"].as_str()),
        (StatusCode::OK, Some("改名"))
    );
    let (st, _) = patch(&root_id, json!({"parent_id": &child_id})).await;
    assert_eq!(st, StatusCode::CONFLICT, "不能移到自己的后代之下");
    let (st, _) = patch(&root_id, json!({})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = patch(&root_id, json!({"filter": {}})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "manual 集合不能设置 filter");
    let (st, _) = patch(MISSING_ULID, json!({"name": "x"})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, moved) = patch(&child_id, json!({"parent_id": null})).await;
    assert_eq!(
        (st, moved["parent_id"].clone()),
        (StatusCode::OK, Value::Null)
    );
    let (st, smart) = patch(
        &smart_id,
        json!({"filter": {"mime": ["image/jpeg", "image/png"]}}),
    )
    .await;
    assert_eq!(
        (st, smart["asset_count"].as_u64()),
        (StatusCode::OK, Some(2))
    );

    // 成员
    let members = |id: &str, op: &str, ids: Vec<&str>| {
        let template = format!("/api/collections/{{collection_id}}/members/{op}");
        let path = format!("/api/collections/{id}/members/{op}");
        let body = json!({"selection": {"kind": "ids", "ids": ids}});
        async move { s.post(&template, &path, body).await }
    };
    let (st, r) = members(&root_id, "add", vec![&a, &b]).await;
    assert_eq!((st, r["count"].as_u64()), (StatusCode::OK, Some(2)));
    let (_, r) = members(&root_id, "add", vec![&a]).await;
    assert_eq!(r["count"], 0, "已在集合中的不计");
    let (st, _) = members(&smart_id, "add", vec![&a]).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = members(MISSING_ULID, "add", vec![&a]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    for op in ["add", "remove"] {
        let (st, _) = s
            .post(
                &format!("/api/collections/{{collection_id}}/members/{op}"),
                &format!("/api/collections/{root_id}/members/{op}"),
                json!({}),
            )
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{op}");
    }
    let (_, detail) = s
        .get("/api/assets/{asset_id}", &format!("/api/assets/{a}"))
        .await;
    assert_eq!(detail["collections"][0]["name"], "根");
    let in_root = s.assets(json!({"collection_id": &root_id})).await;
    assert_eq!(in_root.len(), 2);
    let (st, r) = members(&root_id, "remove", vec![&a]).await;
    assert_eq!((st, r["count"].as_u64()), (StatusCode::OK, Some(1)));
    let (st, _) = members(&smart_id, "remove", vec![&a]).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = members(MISSING_ULID, "remove", vec![&a]).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 删除：子集合一并删除，资源不受影响
    let (_, grandchild) =
        create(json!({"name": "孙", "kind": "manual", "parent_id": &root_id})).await;
    let del = |id: &str| {
        let path = format!("/api/collections/{id}");
        async move {
            s.json(
                Method::DELETE,
                "/api/collections/{collection_id}",
                &path,
                None,
            )
            .await
        }
    };
    let (st, _) = del(&root_id).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = del(&root_id).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, list) = s.get("/api/collections", "/api/collections").await;
    let names: Vec<_> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, vec!["改名", "PNG"], "{grandchild}");
    assert_eq!(s.assets(json!({})).await.len(), 2);

    server.stop().await;
}

#[tokio::test]
async fn path_imports_and_jobs() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (st, roots) = s.get("/api/imports/roots", "/api/imports/roots").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(roots["roots"][0]["path"], s.import_root.to_str().unwrap());
    let (st, _) = s
        .send(
            "/api/imports/roots",
            s.client.get(s.url("/api/imports/roots")),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let import = |body: Value| s.post("/api/imports/paths", "/api/imports/paths", body);
    // 根目录外（存在的目录）与经 .. 越出根目录
    let (st, e) = import(json!({"paths": [s.outside]})).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("path_not_allowed"))
    );
    let (st, _) = import(json!({"paths": [s.import_root.join("..")]})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = import(json!({"paths": [s.import_root.join("..").join("outside")]})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = import(json!({"paths": [s.import_root.join("missing")]})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // 先判断全部路径是否在根目录内，再判断是否存在
    let (st, _) = import(json!({"paths": [s.import_root.join("missing"), s.outside]})).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    let (st, _) = import(json!({"paths": [s.outside.join("missing")]})).await;
    assert_eq!(st, StatusCode::FORBIDDEN, "根目录外不存在的路径也是 403");
    let nul = format!("{}\u{0}x", s.import_root.display());
    let (st, _) = import(json!({"paths": [nul]})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "NUL");
    let (st, _) = import(json!({"paths": [s.import_root], "collection_id": MISSING_ULID})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    for bad in [
        json!({"paths": []}),
        json!({"paths": [""]}),
        json!({"paths": ["relative/dir"]}),
        json!({}),
    ] {
        let (st, _) = import(bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }

    write(&s.import_root.join("dir/ok.png"), &png(8, 8, 1));
    write(&s.import_root.join("dir/sub/deep.png"), &png(8, 8, 2));
    write(&s.import_root.join("dir/bad.txt"), b"not an image");
    let (st, job) = import(json!({"paths": [s.import_root.join("dir")], "recursive": false})).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    // 响应是读取时的状态：调度器可能已经领取了任务
    assert!(
        matches!(job["status"].as_str(), Some("queued" | "running" | "done")),
        "{job}"
    );
    let job_id = job["job_id"].as_str().unwrap().to_string();
    let job = s.wait_job(&job_id).await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": 1, "duplicates": 0, "failed": 1}),
        "非递归"
    );
    assert_eq!(job["first_item_error"]["code"], "unsupported_media");

    // 任务列表
    let (st, page) = s
        .get("/api/jobs", "/api/jobs?status=done&status=failed&limit=10")
        .await;
    assert_eq!(
        (st, page["items"][0]["job_id"].as_str()),
        (StatusCode::OK, Some(job_id.as_str()))
    );
    // 只看有失败项的任务（与 status 取交集）
    let (st, failed_only) = s.get("/api/jobs", "/api/jobs?with_failed_items=true").await;
    assert_eq!(st, StatusCode::OK);
    let ids: Vec<&str> = failed_only["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|j| j["job_id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec![job_id.as_str()]);
    let (_, none) = s
        .get(
            "/api/jobs",
            "/api/jobs?with_failed_items=true&status=queued",
        )
        .await;
    assert_eq!(none["items"].as_array().unwrap().len(), 0);
    let (_, all) = s
        .get("/api/jobs", "/api/jobs?with_failed_items=false")
        .await;
    assert_eq!(
        all["items"].as_array().unwrap().len(),
        page["items"].as_array().unwrap().len()
    );
    for bad in [
        "/api/jobs?with_failed_items=maybe",
        "/api/jobs?with_failed_items=",
        "/api/jobs?status=finished",
        "/api/jobs?limit=0",
        "/api/jobs?limit=x",
        "/api/jobs?cursor=zz",
    ] {
        let (st, _) = s.get("/api/jobs", bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
    }
    let (st, _) = s.send("/api/jobs", s.client.get(s.url("/api/jobs"))).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, _) = s
        .get("/api/jobs/{job_id}", &format!("/api/jobs/{MISSING_ULID}"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s.get("/api/jobs/{job_id}", "/api/jobs/not-a-ulid").await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 任务项
    let items_path = format!("/api/jobs/{job_id}/items");
    let (st, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("{items_path}?status=failed"),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(items["items"][0]["label"], "dir/bad.txt");
    let (_, all) = s
        .get("/api/jobs/{job_id}/items", &format!("{items_path}?limit=1"))
        .await;
    assert!(all["next_cursor"].is_string());
    let (st, _) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("{items_path}?status=nope"),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("{items_path}?limit=1001"),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{MISSING_ULID}/items"),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 取消：已结束的任务返回 409
    let cancel = |id: &str| {
        let path = format!("/api/jobs/{id}/cancel");
        async move {
            s.json(Method::POST, "/api/jobs/{job_id}/cancel", &path, None)
                .await
        }
    };
    let (st, _) = cancel(&job_id).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = cancel(MISSING_ULID).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 重试：唯一的失败项只取决于内容（unsupported_media），不可重试
    let retry = |id: &str| {
        let path = format!("/api/jobs/{id}/retry");
        async move {
            s.json(Method::POST, "/api/jobs/{job_id}/retry", &path, None)
                .await
        }
    };
    assert_eq!(job["retryable"], false, "{job}");
    write(&s.import_root.join("dir/bad.txt"), &png(8, 8, 3));
    let (st, _) = retry(&job_id).await;
    assert_eq!(st, StatusCode::CONFLICT, "retryable=false");
    let (st, _) = retry(MISSING_ULID).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    // 可重试的失败项见 uploads 测试

    // 取消 queued 的任务（上传会话 finish 之前一直是 queued）
    let (_, up) = s
        .post("/api/imports/uploads", "/api/imports/uploads", json!({}))
        .await;
    let up_job = up["job"]["job_id"].as_str().unwrap().to_string();
    let (st, job) = cancel(&up_job).await;
    assert_eq!(
        (st, job["status"].as_str()),
        (StatusCode::OK, Some("cancelled"))
    );

    // 清除已处理（done / cancelled 且没有失败项）：有失败项的导入任务保留
    let (st, r) = s
        .json(
            Method::DELETE,
            "/api/jobs/finished",
            "/api/jobs/finished",
            None,
        )
        .await;
    assert_eq!((st, r["count"].as_u64()), (StatusCode::OK, Some(1)));

    // 移除单个任务：已结束的可以（含有失败项），queued / running 返回 409
    let remove = |id: &str| {
        let path = format!("/api/jobs/{id}");
        async move {
            s.json(Method::DELETE, "/api/jobs/{job_id}", &path, None)
                .await
        }
    };
    let (_, up) = s
        .post("/api/imports/uploads", "/api/imports/uploads", json!({}))
        .await;
    let queued = up["job"]["job_id"].as_str().unwrap().to_string();
    let (st, body) = remove(&queued).await;
    assert_eq!(
        (st, body["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    let (st, _) = remove(&job_id).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = remove(&job_id).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = remove("not-a-ulid").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    cancel(&queued).await;
    let (st, _) = remove(&queued).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert!(
        !s.data_dir
            .join("tmp/uploads")
            .join(up["session_id"].as_str().unwrap())
            .exists()
    );
    let (st, _) = s
        .send(
            "/api/jobs/finished",
            s.client.delete(s.url("/api/jobs/finished")),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (_, page) = s.get("/api/jobs", "/api/jobs").await;
    assert_eq!(page["items"].as_array().unwrap().len(), 0);

    server.stop().await;
}

#[tokio::test]
async fn uploads() {
    let mut server = TestServer::start_with(Options {
        max_upload_batch_bytes: 64 * 1024,
        ..Options::default()
    })
    .await;
    let s = &server;
    let (_, coll) = s
        .post(
            "/api/collections",
            "/api/collections",
            json!({"name": "上传", "kind": "manual"}),
        )
        .await;
    let coll_id = coll["collection_id"].as_str().unwrap();

    let create = |body: Value| s.post("/api/imports/uploads", "/api/imports/uploads", body);
    let (st, _) = create(json!({"expected_files": 0})).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = create(json!({"collection_id": MISSING_ULID})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, up) = create(json!({"collection_id": coll_id, "expected_files": 3})).await;
    assert_eq!(st, StatusCode::CREATED);
    assert_eq!(up["job"]["status"], "queued");
    assert!(
        up["job"]["queue_position"].is_null(),
        "finish 之前不参与排队"
    );
    assert_eq!(up["job"]["progress"]["total"], 3);
    assert_eq!(up["job"]["subject"], "上传");
    let session = up["session_id"].as_str().unwrap().to_string();
    let files_path = format!("/api/imports/uploads/{session}/files");
    let files_t = "/api/imports/uploads/{session_id}/files";
    let upload = |path: &str, form: reqwest::multipart::Form| {
        let rb = s.req(Method::POST, path).multipart(form);
        async move { s.send(files_t, rb).await }
    };

    let (st, r) = upload(
        &files_path,
        form(&[
            ("rain/0412.png", png(16, 16, 1)),
            ("rain/0413.jpg", jpeg(16, 8, 2, None)),
        ]),
    )
    .await;
    assert_eq!((st, r["received"].as_u64()), (StatusCode::OK, Some(2)));
    let (st, r) = upload(&files_path, form(&[("notes.txt", b"plain text".to_vec())])).await;
    assert_eq!((st, r["received"].as_u64()), (StatusCode::OK, Some(1)));
    // 超过单批上限
    let (st, e) = upload(&files_path, form(&[("big.png", vec![0u8; 70 * 1024])])).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, Some("payload_too_large"))
    );
    // 没有 file 部分 / 名字不对
    let other = reqwest::multipart::Form::new().text("note", "x");
    let (st, _) = upload(&files_path, other).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let empty_name =
        reqwest::multipart::Form::new().part("file", reqwest::multipart::Part::bytes(vec![1u8]));
    let (st, _) = upload(&files_path, empty_name).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = upload(
        &format!("/api/imports/uploads/{MISSING_ULID}/files"),
        form(&[("a.png", png(4, 4, 9))]),
    )
    .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let staged = std::fs::read_dir(s.data_dir.join("tmp/uploads").join(&session))
        .unwrap()
        .count();
    assert_eq!(staged, 3, "失败的批次不留下暂存文件");

    let finish_t = "/api/imports/uploads/{session_id}/finish";
    let finish = |id: &str| {
        let path = format!("/api/imports/uploads/{id}/finish");
        async move { s.json(Method::POST, finish_t, &path, None).await }
    };
    let (st, job) = finish(&session).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(job["progress"]["total"], 3);
    let (st, _) = finish(&session).await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = finish(MISSING_ULID).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = upload(&files_path, form(&[("late.png", png(4, 4, 8))])).await;
    assert_eq!(st, StatusCode::CONFLICT, "finish 之后不能再上传");

    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": 2, "duplicates": 0, "failed": 1})
    );
    assert!(
        !s.data_dir.join("tmp/uploads").join(&session).exists(),
        "任务结束后不留下暂存文件（含失败项）"
    );
    assert_eq!(job["retryable"], false, "唯一的失败项只取决于内容");

    // 可重试的失败项：暂存文件在 finish 前丢失（not_found）。重试只重新处理这一项，
    // 只取决于内容的失败项（unsupported_media）保持 failed
    let (_, up) = s
        .post("/api/imports/uploads", "/api/imports/uploads", json!({}))
        .await;
    let session = up["session_id"].as_str().unwrap().to_string();
    let files_path = format!("/api/imports/uploads/{session}/files");
    let staged_dir = s.data_dir.join("tmp/uploads").join(&session);
    let staged = || -> std::collections::BTreeSet<std::path::PathBuf> {
        std::fs::read_dir(&staged_dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect()
    };
    upload(
        &files_path,
        form(&[("x.png", png(12, 12, 1)), ("notes.txt", b"text".to_vec())]),
    )
    .await;
    let before = staged();
    upload(&files_path, form(&[("y.png", png(12, 12, 2))])).await;
    let lost = staged().difference(&before).next().unwrap().clone();
    std::fs::remove_file(lost).unwrap();
    let (_, job) = finish(&session).await;
    let job_id = job["job_id"].as_str().unwrap().to_string();
    let job = s.wait_job(&job_id).await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": 1, "duplicates": 0, "failed": 2})
    );
    assert_eq!(job["retryable"], true, "{job}");
    let (st, job) = s
        .json(
            Method::POST,
            "/api/jobs/{job_id}/retry",
            &format!("/api/jobs/{job_id}/retry"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(job["progress"]["failed"], 1, "只重置可重试的一项");
    let job = s.wait_job(&job_id).await;
    assert_eq!(job["progress"]["failed"], 2, "文件仍然缺失");
    let (_, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{job_id}/items?status=failed"),
        )
        .await;
    let codes: std::collections::BTreeMap<&str, &str> = items["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| {
            (
                i["label"].as_str().unwrap(),
                i["error"]["code"].as_str().unwrap(),
            )
        })
        .collect();
    assert_eq!(
        codes,
        std::collections::BTreeMap::from([
            ("notes.txt", "unsupported_media"),
            ("y.png", "not_found")
        ])
    );
    let in_coll = s.assets(json!({"collection_id": coll_id})).await;
    let mut titles: Vec<_> = in_coll
        .iter()
        .map(|a| a["title"].as_str().unwrap())
        .collect();
    titles.sort();
    assert_eq!(titles, vec!["0412", "0413"]);
    let (_, detail) = s
        .get(
            "/api/assets/{asset_id}",
            &format!("/api/assets/{}", in_coll[0]["asset_id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(detail["sources"][0]["importer"], "builtin:upload");
    assert!(detail["sources"][0]["original_path"].is_null());
    assert!(
        detail["sources"][0]["original_name"]
            .as_str()
            .unwrap()
            .starts_with("rain/")
    );

    server.stop().await;
}

#[tokio::test]
async fn media() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (a, _) = seed_two(s).await;
    let thumbs = "/media/thumbs/{asset_id}";
    let originals = "/media/originals/{asset_id}";

    let res = s
        .req(Method::GET, &format!("/media/thumbs/{a}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    contract().check_response(&Method::GET, thumbs, res.status(), None);
    assert_eq!(res.headers()["content-type"], "image/jpeg");
    assert_eq!(
        res.headers()["cache-control"],
        "public, max-age=31536000, immutable"
    );
    let etag = res.headers()["etag"].to_str().unwrap().to_string();
    let thumb = image::load_from_memory(&res.bytes().await.unwrap()).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (40, 20), "不放大");
    let res = s
        .req(Method::GET, &format!("/media/thumbs/{a}"))
        .header("if-none-match", &etag)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    contract().check_response(&Method::GET, thumbs, res.status(), None);
    let res = s
        .req(Method::GET, &format!("/media/thumbs/{a}?size=512"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert!(
        s.data_dir
            .join(format!("cache/thumbs/{a}_512.jpg"))
            .exists(),
        "512 按需生成"
    );

    let (st, _) = s
        .send(
            thumbs,
            s.req(Method::GET, &format!("/media/thumbs/{a}?size=100")),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, _) = s
        .send(
            thumbs,
            s.req(Method::GET, &format!("/media/thumbs/{MISSING_ASSET}")),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s
        .send(thumbs, s.client.get(s.url(&format!("/media/thumbs/{a}"))))
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    let original = png(40, 20, 1);
    let res = s
        .req(Method::GET, &format!("/media/originals/{a}"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    contract().check_response(&Method::GET, originals, res.status(), None);
    assert_eq!(res.headers()["content-type"], "image/png");
    assert_eq!(res.headers()["etag"], format!("\"{a}\""));
    assert_eq!(res.bytes().await.unwrap().as_ref(), original.as_slice());
    let res = s
        .req(Method::GET, &format!("/media/originals/{a}"))
        .header("range", "bytes=0-7")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    contract().check_response(&Method::GET, originals, res.status(), None);
    assert_eq!(res.bytes().await.unwrap().as_ref(), &original[..8]);
    let res = s
        .req(Method::GET, &format!("/media/originals/{a}"))
        .header("if-none-match", format!("\"{a}\""))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    let (st, _) = s
        .send(
            originals,
            s.req(Method::GET, &format!("/media/originals/{MISSING_ASSET}")),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s
        .send(
            originals,
            s.client.get(s.url(&format!("/media/originals/{a}"))),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    server.stop().await;
}

/// `GET /media/originals/{id}?download=true` 另带 `Content-Disposition`（标题生成的文件名、ASCII 回退名与
/// RFC 5987 编码）；ETag、缓存头、Range、304 与 416 与不带参数时相同；不带或不是 true 时没有这个头。
#[tokio::test]
async fn original_download_headers() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (a, b) = seed_two(s).await;
    let originals = "/media/originals/{asset_id}";
    for (id, title) in [(&a, "雨夜/街景. "), (&b, "photo.JPG")] {
        let (st, _) = s
            .json(
                Method::PATCH,
                "/api/assets/{asset_id}",
                &format!("/api/assets/{id}"),
                Some(json!({"title": title})),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
    }
    let original = png(40, 20, 1);
    let get = |path: String| s.req(Method::GET, &path);
    let plain = get(format!("/media/originals/{a}")).send().await.unwrap();
    let res = get(format!("/media/originals/{a}?download=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    contract().check_response(&Method::GET, originals, res.status(), None);
    assert_eq!(
        res.headers()["content-disposition"],
        "attachment; filename=\"_____.png\"; \
         filename*=UTF-8''%E9%9B%A8%E5%A4%9C_%E8%A1%97%E6%99%AF.png",
        "非法字符换成 _，末尾的点与空白去掉，中文百分号编码，回退名的非 ASCII 字符换成 _"
    );
    for h in ["etag", "cache-control", "content-type"] {
        assert_eq!(res.headers()[h], plain.headers()[h], "{h} 与不带参数时相同");
    }
    assert!(plain.headers().get("content-disposition").is_none());
    assert_eq!(res.bytes().await.unwrap().as_ref(), original.as_slice());
    // 标题已以扩展名结尾（大小写不同）时不重复
    let res = get(format!("/media/originals/{b}?download=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(
        res.headers()["content-disposition"],
        "attachment; filename=\"photo.JPG\"; filename*=UTF-8''photo.JPG"
    );
    assert_eq!(res.headers()["content-type"], "image/jpeg");
    // 契约第 1–6 步中前端也要对齐的几处（与 domain 的共用向量 dl-26 … dl-47 相同）：反复去掉首尾空白与末尾的点、
    // U+0085 先换成 _、U+FEFF 不是空白、Windows 保留名、.jpeg
    for (id, title, want_fallback, want_encoded) in [
        (&a, "a . .", "a.png", "a.png"),
        (&a, "\u{85}title\u{85}", "_title_.png", "_title_.png"),
        (
            &a,
            "\u{feff}x\u{feff}",
            "_x_.png",
            "%EF%BB%BFx%EF%BB%BF.png",
        ),
        (&a, "CON", "_CON.png", "_CON.png"),
        (&a, "con.backup", "_con.backup.png", "_con.backup.png"),
        // 契约 `ae4426f`：COM0 / LPT0、上标数字、第一个点之前的末尾空白（dl-35、dl-45、dl-47）
        (&a, "COM0", "_COM0.png", "_COM0.png"),
        (&a, "CON .txt", "_CON .txt.png", "_CON%20.txt.png"),
        (&a, "LPT\u{b9}", "_LPT_.png", "_LPT%C2%B9.png"),
        (&b, "photo.JPEG", "photo.JPEG", "photo.JPEG"),
        (&b, "photo.jpeg ", "photo.jpeg", "photo.jpeg"),
    ] {
        let (st, _) = s
            .json(
                Method::PATCH,
                "/api/assets/{asset_id}",
                &format!("/api/assets/{id}"),
                Some(json!({"title": title})),
            )
            .await;
        assert_eq!(st, StatusCode::OK, "{title:?}");
        let res = get(format!("/media/originals/{id}?download=true"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{title:?}");
        assert_eq!(
            res.headers()["content-disposition"],
            format!("attachment; filename=\"{want_fallback}\"; filename*=UTF-8''{want_encoded}")
                .as_str(),
            "{title:?}"
        );
    }
    // Range：206，同样带下载头
    let res = get(format!("/media/originals/{a}?download=true"))
        .header("range", "bytes=0-7")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
    contract().check_response(&Method::GET, originals, res.status(), None);
    assert!(
        res.headers()["content-disposition"]
            .to_str()
            .unwrap()
            .starts_with("attachment;")
    );
    assert_eq!(res.headers()["etag"], format!("\"{a}\""));
    assert_eq!(res.bytes().await.unwrap().as_ref(), &original[..8]);
    // If-None-Match：304
    let res = get(format!("/media/originals/{a}?download=true"))
        .header("if-none-match", format!("\"{a}\""))
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
    assert_eq!(res.headers()["etag"], format!("\"{a}\""));
    // Range 超出文件范围：416（Error），Content-Range 照旧
    let rb = get(format!("/media/originals/{a}?download=true"))
        .header("range", format!("bytes={}-", original.len() + 10));
    let res = rb.try_clone().unwrap().send().await.unwrap();
    assert_eq!(
        res.headers()["content-range"].to_str().unwrap(),
        format!("bytes */{}", original.len())
    );
    let (st, body) = s.send(originals, rb).await;
    assert_eq!(
        (st, body["error"]["code"].as_str()),
        (StatusCode::RANGE_NOT_SATISFIABLE, Some("invalid_request"))
    );
    // download 不是 true：与不带参数相同（契约：只有 true 生效，其它值按未提供处理）
    for q in [
        "download=false",
        "download=1",
        "download=yes",
        "download=TRUE",
        "download",
        "download=",
        "download=%zz",
        "%zz",
    ] {
        let res = get(format!("/media/originals/{a}?{q}"))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{q}");
        assert!(res.headers().get("content-disposition").is_none(), "{q}");
    }
    // 不存在：404；未鉴权：401
    let (st, _) = s
        .send(
            originals,
            get(format!("/media/originals/{MISSING_ASSET}?download=true")),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s
        .send(
            originals,
            s.client
                .get(s.url(&format!("/media/originals/{a}?download=true"))),
        )
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    server.stop().await;
}

#[tokio::test]
async fn serves_single_page_app() {
    let web = tempfile::tempdir().unwrap();
    std::fs::write(
        web.path().join("index.html"),
        "<!doctype html><title>Descrit</title>",
    )
    .unwrap();
    std::fs::create_dir_all(web.path().join("assets")).unwrap();
    std::fs::write(web.path().join("assets/app.js"), "console.log(1)").unwrap();
    let mut server = TestServer::start_with(Options {
        web_dir: Some(web.path().to_path_buf()),
        ..Options::default()
    })
    .await;
    let s = &server;
    for path in ["/", "/library", "/jobs/123"] {
        let res = s.client.get(s.url(path)).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::OK, "{path}");
        assert!(res.text().await.unwrap().contains("<title>Descrit</title>"));
    }
    let res = s.client.get(s.url("/assets/app.js")).send().await.unwrap();
    assert_eq!(res.text().await.unwrap(), "console.log(1)");
    let res = s.client.get(s.url("/api/unknown")).send().await.unwrap();
    assert_eq!(
        res.status(),
        StatusCode::NOT_FOUND,
        "/api 下不回落到 index.html"
    );
    contract().check_schema("Error", &res.json::<Value>().await.unwrap());
    // 静态文件只支持 GET / HEAD：其它方法同样返回 Error
    let res = s.client.post(s.url("/library")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    contract().check_schema("Error", &res.json::<Value>().await.unwrap());
    server.stop().await;
}

/// 所有错误响应都是 JSON 的 Error 结构（契约 README「未知路由与方法」），包括框架层面的错误。
#[tokio::test]
async fn framework_errors_are_error_json() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (a, _) = seed_two(s).await;
    let error_json = |what: &str, res: reqwest::Response, status: StatusCode, code: &str| {
        assert_eq!(res.status(), status, "{what}");
        let what = what.to_string();
        let code = code.to_string();
        async move {
            let body: Value = res.json().await.unwrap_or_else(|e| panic!("{what}: {e}"));
            contract().check_schema("Error", &body);
            assert_eq!(body["error"]["code"], code.as_str(), "{what}");
        }
    };

    // 不是 multipart 的 files 请求
    let (_, up) = s
        .post("/api/imports/uploads", "/api/imports/uploads", json!({}))
        .await;
    let files = format!(
        "/api/imports/uploads/{}/files",
        up["session_id"].as_str().unwrap()
    );
    let (st, body) = s
        .send(
            "/api/imports/uploads/{session_id}/files",
            s.req(Method::POST, &files).json(&json!({"file": "x"})),
        )
        .await;
    assert_eq!(
        (st, body["error"]["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request"))
    );

    // 无法解码的路径参数（不是 UTF-8）与格式不合法的 ID 一样返回 404
    for (template, path) in [
        ("/api/assets/{asset_id}", "/api/assets/%FF%FE"),
        ("/api/jobs/{job_id}", "/api/jobs/%C3%28"),
        ("/media/thumbs/{asset_id}", "/media/thumbs/%FF"),
    ] {
        let (st, body) = s.get(template, path).await;
        assert_eq!(
            (st, body["error"]["code"].as_str()),
            (StatusCode::NOT_FOUND, Some("not_found")),
            "{path}"
        );
    }

    // 方法不允许：405 + Error(invalid_request)，保留 Allow
    for (method, path) in [
        (Method::PUT, "/api/assets/query"),
        (Method::DELETE, "/api/health"),
        (Method::GET, "/api/trash/empty"),
        (Method::POST, "/media/thumbs/x"),
    ] {
        let res = s.req(method.clone(), path).send().await.unwrap();
        assert!(res.headers().contains_key("allow"), "{method} {path}");
        error_json(
            &format!("{method} {path}"),
            res,
            StatusCode::METHOD_NOT_ALLOWED,
            "invalid_request",
        )
        .await;
    }

    // 未知路由
    for path in ["/api/nope", "/api/assets/x/y/z", "/media/nope/x"] {
        let res = s.req(Method::GET, path).send().await.unwrap();
        error_json(path, res, StatusCode::NOT_FOUND, "not_found").await;
    }

    // Range 超出文件范围：416 + Content-Range: bytes */<size>
    let size = png(40, 20, 1).len();
    let rb = s
        .req(Method::GET, &format!("/media/originals/{a}"))
        .header("range", format!("bytes={}-", size + 10));
    let res = rb.try_clone().unwrap().send().await.unwrap();
    assert_eq!(
        res.headers()["content-range"].to_str().unwrap(),
        format!("bytes */{size}")
    );
    let (st, body) = s.send("/media/originals/{asset_id}", rb).await;
    assert_eq!(
        (st, body["error"]["code"].as_str()),
        (StatusCode::RANGE_NOT_SATISFIABLE, Some("invalid_request"))
    );

    // 请求体不是 JSON
    let (st, _) = s
        .send(
            "/api/assets/query",
            s.req(Method::POST, "/api/assets/query")
                .header("content-type", "text/plain")
                .body("{}"),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);

    server.stop().await;
}

/// 写请求来源（契约 README 全局规则）：带 Origin 时必须与服务自身来源一致；
/// 不带 Origin 时 Sec-Fetch-Site 必须是 same-origin 或 none；两者都没有（脚本）时放行。
#[tokio::test]
async fn cross_origin_writes_are_rejected() {
    let mut server = TestServer::start().await;
    let s = &server;
    let (a, _) = seed_two(s).await;
    let cookie = s.login().await;
    s.post(
        "/api/assets/trash",
        "/api/assets/trash",
        json!({"selection": {"kind": "ids", "ids": [&a]}}),
    )
    .await;
    let trashed = || async {
        let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
        stats["trashed"].as_u64().unwrap()
    };
    let empty_trash = |header: (&'static str, String)| {
        s.client
            .post(s.url("/api/trash/empty"))
            .header("cookie", &cookie)
            .header(header.0, header.1)
    };

    // 复现评审中的问题：同一主机其它端口的网页带着会话 cookie 清空回收站
    for header in [
        ("origin", s.other_port_origin()),
        ("origin", "http://evil.example".to_string()),
        ("origin", "null".to_string()),
        ("sec-fetch-site", "cross-site".to_string()),
        ("sec-fetch-site", "same-site".to_string()),
    ] {
        let res = empty_trash(header.clone()).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN, "{header:?}");
        let body: Value = res.json().await.unwrap();
        contract().check_schema("Error", &body);
        assert_eq!(body["error"]["code"], "forbidden");
    }
    assert_eq!(trashed().await, 1, "被拒绝的请求没有执行");

    // 其它写接口同样受限，包括登录与注销
    let foreign = s.other_port_origin();
    for rb in [
        s.client
            .post(s.url("/api/session"))
            .json(&json!({"token": TOKEN})),
        s.client.delete(s.url("/api/session")),
        s.req(Method::PATCH, &format!("/api/assets/{a}"))
            .json(&json!({"title": "x"})),
        s.req(Method::POST, "/api/collections")
            .json(&json!({"name": "x", "kind": "manual"})),
    ] {
        let res = rb.header("origin", &foreign).send().await.unwrap();
        assert_eq!(res.status(), StatusCode::FORBIDDEN);
    }
    // 读请求不受限
    let res = s
        .req(Method::GET, "/api/meta")
        .header("origin", &foreign)
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);

    // 允许的来源
    let (st, _) = s
        .send(
            "/api/assets/{asset_id}",
            s.req(Method::PATCH, &format!("/api/assets/{a}"))
                .header("sec-fetch-site", "same-origin")
                .json(&json!({"title": "同源"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, _) = s
        .send(
            "/api/collections",
            s.req(Method::POST, "/api/collections")
                .header("sec-fetch-site", "none")
                .json(&json!({"name": "直接访问", "kind": "manual"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let (st, _) = s
        .send(
            "/api/collections",
            s.req(Method::POST, "/api/collections")
                .header("origin", "https://descrit.test")
                .json(&json!({"name": "反向代理", "kind": "manual"})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "allowed_hosts 中的主机");
    let (st, job) = s
        .send("/api/trash/empty", empty_trash(("origin", s.origin())))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(trashed().await, 0);

    server.stop().await;
}

/// 契约中每个需要鉴权的接口，未登录时都返回 401（在解析请求体与路径参数之前）。
#[tokio::test]
async fn every_protected_operation_requires_auth() {
    let mut server = TestServer::start().await;
    let s = &server;
    let mut checked = 0;
    for (template, item) in contract_doc()["paths"].as_object().unwrap() {
        for (method, op) in item.as_object().unwrap() {
            let method = match method.as_str() {
                "get" => Method::GET,
                "post" => Method::POST,
                "patch" => Method::PATCH,
                "put" => Method::PUT,
                "delete" => Method::DELETE,
                _ => continue, // parameters 等
            };
            if op.get("security") == Some(&json!([])) {
                continue;
            }
            let path = template
                .replace("{asset_id}", MISSING_ASSET)
                .replace("{collection_id}", MISSING_ULID)
                .replace("{session_id}", MISSING_ULID)
                .replace("{job_id}", MISSING_ULID)
                .replace("{proposal_id}", MISSING_ULID)
                .replace("{term_id}", "1")
                .replace("{model_id}", "wd-test")
                .replace("{revision}", "1")
                .replace("{vocabulary_id}", MISSING_ULID)
                .replace("{entity_id}", MISSING_ULID)
                .replace("{group_id}", MISSING_ULID)
                .replace("{batch_id}", MISSING_ULID)
                .replace("{profile_id}", MISSING_ULID)
                .replace("{version}", "1")
                .replace("{dataset_id}", MISSING_ULID)
                .replace("{target_id}", MISSING_ULID)
                .replace("{build_id}", MISSING_ULID)
                .replace("{run_id}", MISSING_ULID)
                .replace("{export_id}", MISSING_ULID)
                .replace("{item_id}", "onnxruntime-cpu")
                .replace("{name}", "missing")
                .replace("{preset_id}", MISSING_ULID)
                .replace("{item_key}", MISSING_ASSET)
                .replace("{call_id}", MISSING_ULID)
                .replace("{index}", "0");
            let mut rb = s.client.request(method.clone(), s.url(&path));
            if matches!(method, Method::POST | Method::PATCH | Method::PUT) {
                rb = rb.json(&json!({}));
            }
            let (st, body) = s.send(template, rb).await;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {template}");
            assert_eq!(body["error"]["code"], "unauthorized");
            checked += 1;
        }
    }
    assert_eq!(
        checked, 143,
        "受保护的接口数（M1 32、M2a 16、M2b 参考词库 7、等价与统一 5、实体 5、问题 5、批次 8、M3 profile 9、\
         数据集与目标 12、构建与产物 15、导出 5、自动获取 1、远程提供方与凭据 12、提示词预设 7、调用记录 4）：\
         契约中的全部接口"
    );
    server.stop().await;
}
