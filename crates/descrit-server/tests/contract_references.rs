//! M2b 契约测试：参考词库与参考词条的每个接口，契约声明的全部状态码都被请求到，响应体按契约
//! schema 校验（401 由 contract.rs 的 `every_protected_operation_requires_auth` 覆盖）；以及在真实 SQLite
//! 上的名称解析、模型标签表的登记与按名称更新、unknown 的补全与相关事件。等价接口在后续工作包中实现，
//! 这里需要等价关系时在服务停止期间直接写库。

mod common;

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use common::*;
use descrit_app::TagCategory;
use descrit_app::testing::{FakeModels, TEST_MODEL};
use reqwest::multipart::{Form, Part};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const MISSING_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const LIST: &str = "/api/reference-vocabularies";
const ONE: &str = "/api/reference-vocabularies/{vocabulary_id}";
const ORDER: &str = "/api/reference-vocabularies/order";
const TERMS: &str = "/api/reference-terms";

async fn fake_server() -> (TestServer, Arc<FakeModels>) {
    let models = Arc::new(FakeModels::default());
    let server = TestServer::start_with(Options {
        models: Some(models.clone()),
        ..Options::default()
    })
    .await;
    (server, models)
}

fn import_form(file: Vec<u8>, file_name: &str, options: &Value) -> Form {
    Form::new()
        .part("file", Part::bytes(file).file_name(file_name.to_string()))
        .part(
            "options",
            Part::text(options.to_string())
                .mime_str("application/json")
                .unwrap(),
        )
}

async fn import(s: &TestServer, form: Form) -> (StatusCode, Value) {
    s.send(LIST, s.req(Method::POST, LIST).multipart(form))
        .await
}

async fn import_csv(s: &TestServer, name: &str, body: &str) -> Value {
    let (st, v) = import(
        s,
        import_form(
            body.as_bytes().to_vec(),
            &format!("{name}.csv"),
            &json!({"name": name, "format": "csv"}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    v
}

async fn patch(s: &TestServer, id: &str, body: Value) -> (StatusCode, Value) {
    s.json(Method::PATCH, ONE, &format!("{LIST}/{id}"), Some(body))
        .await
}

fn id(v: &Value) -> String {
    v["vocabulary_id"].as_str().unwrap().to_string()
}

async fn terms(s: &TestServer, query: &str) -> (StatusCode, Value) {
    s.get(TERMS, &format!("{TERMS}?{query}")).await
}

fn names(page: &Value) -> Vec<String> {
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|i| i["name"].as_str().unwrap().to_string())
        .collect()
}

async fn seed(s: &TestServer, n: u8) -> Vec<String> {
    for i in 0..n {
        write(
            &s.import_root.join(format!("refs/{i:02}.png")),
            &png(40 + u32::from(i), 30, i),
        );
    }
    let job = s.import_dir(&s.import_root.join("refs")).await;
    assert_eq!(job["result"]["added"], u64::from(n), "{job}");
    let mut assets = s.assets(json!({})).await;
    assets.sort_by_key(|a| a["title"].as_str().unwrap().to_string());
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

async fn verify(s: &TestServer, asset: &str, rev: u64, tags: &[&str]) -> Value {
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{asset}/baseline"),
            json!({"action": "verify", "expected_revision": rev,
                   "content": {"tags": tags, "nl": null, "nl_links": [], "rating": null, "items": []}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    r
}

/// 按名称取资源库词条。
async fn library_term(s: &TestServer, name: &str) -> Value {
    let (_, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": [name]}),
        )
        .await;
    let exact = r["items"][0]["exact"].clone();
    assert!(exact.is_object(), "{name}: {r}");
    let (_, t) = s
        .get(
            "/api/terms/{term_id}",
            &format!("/api/terms/{}", exact["term_id"]),
        )
        .await;
    t
}

/// 列表、导入（每种状态）、详情、修改、排序与删除。
#[tokio::test]
async fn reference_vocabularies_every_status() {
    let (mut s, _models) = fake_server().await;
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();

    // 启动时模型标签表已登记：默认启用、排在最前、booru 预设
    let (st, list) = s.get(LIST, LIST).await;
    assert_eq!(st, StatusCode::OK);
    let model = list["items"][0].clone();
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    assert_eq!(
        model["origin"],
        json!({"kind": "model", "model_id": TEST_MODEL, "file_name": null, "format": null})
    );
    assert_eq!(
        (
            model["enabled"].clone(),
            model["priority"].clone(),
            model["term_count"].clone()
        ),
        (json!(true), json!(0), json!(7))
    );
    assert_eq!(
        model["source_categories"],
        json!([
            {"value": "0", "count": 5, "maps_to": "general"},
            {"value": "4", "count": 2, "maps_to": "character"}
        ])
    );
    let model_id = id(&model);

    // 一个 unknown 词条：导入同名参考词条后改为具体分类
    let assets = seed(&s, 1).await;
    verify(&s, &assets[0], 0, &["kitty", "1girl"]).await;
    assert_eq!(library_term(&s, "kitty").await["category"], "unknown");
    assert_eq!(
        library_term(&s, "1girl").await["category"],
        "general",
        "取自模型的参考词库"
    );
    // 导入与提交的事件（导入任务结束时的 collections.changed 可能晚约 1 秒）
    events
        .collect_until(|e| e.iter().any(|x| x["type"] == "collections.changed"))
        .await;
    while events.next(Duration::from_millis(1500)).await.is_some() {}

    // 201：CSV（表头、CRLF、引号、BOM），booru 预设
    let (st, v) = import(
        &s,
        import_form(
            "\u{feff}name,category,count\r\nkitty,0,50\r\n\"long, hair\",0,9\r\nrating:safe,9,1\r\nartist_x,1,\r\n"
                .as_bytes()
                .to_vec(),
            "danbooru.csv",
            &json!({"name": "danbooru", "format": "csv", "csv": {"has_header": true}, "note": "export"}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(
        v["origin"],
        json!({"kind": "file", "model_id": null, "file_name": "danbooru.csv", "format": "csv"})
    );
    assert_eq!(
        (v["priority"].clone(), v["term_count"].clone()),
        (json!(1), json!(4))
    );
    assert_eq!(
        v["source_categories"],
        json!([
            {"value": "0", "count": 2, "maps_to": "general"},
            {"value": "1", "count": 1, "maps_to": "artist"},
            {"value": "9", "count": 1, "maps_to": "exclude"}
        ])
    );
    assert_eq!(v["note"], "export");
    let danbooru = id(&v);
    assert_eq!(
        library_term(&s, "kitty").await["category"],
        "general",
        "unknown 的补全"
    );
    let seen = events
        .collect_until(|e| e.iter().any(|x| x["type"] == "terms.changed"))
        .await;
    assert_eq!(seen[0]["type"], "reference_vocabularies.changed");

    // 201：JSON（分类为数字或字符串）、每行一个名称（预设 none、停用）
    let (st, j) = import(
        &s,
        import_form(
            br#"[{"name": "x", "category": 4, "count": 2}, {"name": "y", "category": "copyright"}]"#.to_vec(),
            "tags.json",
            &json!({"name": "json", "format": "json"}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{j}");
    assert_eq!(
        j["source_categories"],
        json!([
            {"value": "4", "count": 1, "maps_to": "character"},
            {"value": "copyright", "count": 1, "maps_to": "unknown"}
        ])
    );
    let (st, l) = import(
        &s,
        import_form(
            b"a\r\nb\r\n\r\na\r\n".to_vec(),
            "names.txt",
            &json!({"name": "lines", "format": "lines", "enabled": false, "category_preset": "none"}),
        ),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{l}");
    assert_eq!(
        (
            l["enabled"].clone(),
            l["term_count"].clone(),
            l["source_categories"].clone()
        ),
        (
            json!(false),
            json!(2),
            json!([{"value": "", "count": 2, "maps_to": "unknown"}])
        )
    );
    let json_id = id(&j);
    let lines = id(&l);

    // 400：选项与文件的各种错误（无法解析时带 details.line）
    let options = json!({"name": "bad", "format": "csv"});
    let cases: Vec<(Form, Option<u64>)> = vec![
        (import_form(b"a,0,x\n".to_vec(), "a.csv", &options), Some(1)),
        // 次数超过 i64::MAX（此前为 500）
        (
            import_form(
                b"a,0,1\nb,0,9223372036854775808\n".to_vec(),
                "a.csv",
                &options,
            ),
            Some(2),
        ),
        (
            import_form(
                b"[{\"name\": \"a\"},\n{\"name\": \"b\", \"count\": 18446744073709551615}]"
                    .to_vec(),
                "a.json",
                &json!({"name": "bad", "format": "json"}),
            ),
            Some(2),
        ),
        (
            import_form(
                b"[\n{\"name\": 1}]".to_vec(),
                "a.json",
                &json!({"name": "bad", "format": "json"}),
            ),
            Some(2),
        ),
        (
            import_form(
                b"a\n".to_vec(),
                "a.csv",
                &json!({"name": "", "format": "csv"}),
            ),
            None,
        ),
        (
            import_form(
                b"a\n".to_vec(),
                "a.csv",
                &json!({"name": "bad", "format": "xml"}),
            ),
            None,
        ),
        (
            import_form(
                b"a\n".to_vec(),
                "a.csv",
                &json!({"name": "bad", "format": "csv", "extra": 1}),
            ),
            None,
        ),
        (
            Form::new().part("file", Part::bytes(b"a".to_vec()).file_name("a.csv")),
            None,
        ),
        (
            Form::new().part("options", Part::text(options.to_string())),
            None,
        ),
        (
            Form::new()
                .part("file", Part::bytes(b"a".to_vec()).file_name("a.csv"))
                .part("options", Part::text("{not json")),
            None,
        ),
        (
            import_form(b"a\n".to_vec(), "a.csv", &options).part("other", Part::text("x")),
            None,
        ),
    ];
    for (i, (form, line)) in cases.into_iter().enumerate() {
        let (st, e) = import(&s, form).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "case {i}: {e}");
        if let Some(line) = line {
            assert_eq!(e["error"]["details"]["line"], line, "case {i}: {e}");
        }
    }
    let (st, e) = s
        .send(LIST, s.req(Method::POST, LIST).json(&json!({})))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "不是 multipart：{e}");

    // 409：名称已存在
    let (st, e) = import(
        &s,
        import_form(
            b"z\n".to_vec(),
            "z.csv",
            &json!({"name": "danbooru", "format": "csv"}),
        ),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );

    // 413：文件超过 64 MiB
    let big = vec![b'a'; 64 * 1024 * 1024 + 1];
    let (st, e) = import(&s, import_form(big, "big.csv", &options)).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::PAYLOAD_TOO_LARGE, Some("payload_too_large"))
    );
    // 400：去重之后超过 50 万个名称（没有建出参考词库）
    let mut many = String::with_capacity(5_000_000);
    for i in 0..=descrit_domain::REFERENCE_NAMES_MAX {
        many.push_str(&format!("n{i}\n"));
    }
    let (st, e) = import(
        &s,
        import_form(
            many.into_bytes(),
            "many.txt",
            &json!({"name": "many", "format": "lines"}),
        ),
    )
    .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_request")),
        "{e}"
    );
    let (_, list) = s.get(LIST, LIST).await;
    assert!(
        !list["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|v| v["name"] == "many")
    );

    // 详情：200 / 404（不存在、格式不合法）
    let (st, one) = s.get(ONE, &format!("{LIST}/{danbooru}")).await;
    assert_eq!(
        (st, one["name"].as_str()),
        (StatusCode::OK, Some("danbooru"))
    );
    for bad in [MISSING_ULID, "not-a-ulid"] {
        let (st, _) = s.get(ONE, &format!("{LIST}/{bad}")).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{bad}");
    }

    // 修改：200（改名、映射含 exclude、备注清除）/ 400 / 404 / 409
    let (st, p) = patch(
        &s,
        &danbooru,
        json!({"name": "booru export", "category_map": {"0": "general", "1": "exclude"}, "note": null}),
    )
    .await;
    assert_eq!(st, StatusCode::OK, "{p}");
    assert_eq!(p["name"], "booru export");
    assert_eq!(p["note"], Value::Null);
    assert_eq!(
        p["source_categories"][1],
        json!({"value": "1", "count": 1, "maps_to": "exclude"})
    );
    assert_eq!(
        p["source_categories"][2],
        json!({"value": "9", "count": 1, "maps_to": "unknown"}),
        "整体替换"
    );
    for bad in [
        json!({}),
        json!({"category_map": {"0": "bogus"}}),
        json!({"enabled": "yes"}),
        json!({"name": "   "}),
        json!({"unknown": 1}),
    ] {
        let (st, e) = patch(&s, &danbooru, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    let (st, _) = patch(&s, MISSING_ULID, json!({"enabled": false})).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, e) = patch(&s, &danbooru, json!({"name": "json"})).await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    // 模型登记的也可以改名、停用
    let (st, m) = patch(&s, &model_id, json!({"name": "WD tags"})).await;
    assert_eq!((st, m["name"].as_str()), (StatusCode::OK, Some("WD tags")));

    // 排序：200 / 400（缺少、多出、重复、格式）
    let order = |ids: Vec<&str>| json!({"vocabulary_ids": ids});
    let (st, o) = s
        .post(
            ORDER,
            ORDER,
            order(vec![&lines, &json_id, &model_id, &danbooru]),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{o}");
    assert_eq!(
        o["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| (
                v["vocabulary_id"].as_str().unwrap(),
                v["priority"].as_u64().unwrap()
            ))
            .collect::<Vec<_>>(),
        [
            (lines.as_str(), 0),
            (json_id.as_str(), 1),
            (model_id.as_str(), 2),
            (danbooru.as_str(), 3)
        ]
    );
    for bad in [
        order(vec![&lines, &json_id, &model_id]),
        order(vec![&lines, &json_id, &model_id, &danbooru, MISSING_ULID]),
        order(vec![&lines, &lines, &json_id, &model_id, &danbooru]),
        json!({"vocabulary_ids": ["bad"]}),
        json!({}),
    ] {
        let (st, e) = s.post(ORDER, ORDER, bad.clone()).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }

    // 删除：409（模型登记的）/ 204 / 404
    let (st, e) = s
        .json(Method::DELETE, ONE, &format!("{LIST}/{model_id}"), None)
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::CONFLICT, Some("conflict"))
    );
    let (st, _) = s
        .json(Method::DELETE, ONE, &format!("{LIST}/{json_id}"), None)
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = s
        .json(Method::DELETE, ONE, &format!("{LIST}/{json_id}"), None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, list) = s.get(LIST, LIST).await;
    assert_eq!(
        list["items"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["priority"].as_u64().unwrap())
            .collect::<Vec<_>>(),
        [0, 1, 2],
        "顺序保持连续"
    );
    // 每个修改都推送了 reference_vocabularies.changed
    let seen = events
        .collect_until(|e| {
            e.iter()
                .filter(|x| x["type"] == "reference_vocabularies.changed")
                .count()
                >= 6
        })
        .await;
    assert!(
        seen.iter().all(|e| e["type"] != "library.changed"),
        "{seen:?}"
    );
    s.stop().await;
    assert_counts_consistent(&s.data_dir);
}

/// 建议（前缀先于包含、count 排序、exclude 不返回、同名取优先的、library_term）与浏览（只能一个
/// vocabulary_id、游标），以及 400 与 404。
#[tokio::test]
async fn reference_terms_suggest_and_browse() {
    let (mut s, _models) = fake_server().await;
    // 模型的参考词库同样有 long_hair：停用它，只看这里导入的参考词库
    let (_, list) = s.get(LIST, LIST).await;
    let (st, _) = patch(&s, &id(&list["items"][0]), json!({"enabled": false})).await;
    assert_eq!(st, StatusCode::OK);
    let a = id(&import_csv(
        &s,
        "a",
        "long_hair,0,100\nlong_sleeves,0,300\nhair_ornament,0,50\nblonde_hair,0,500\nrating_safe,9,900\nshort_hair,4,10\nnocount,0,\n",
    )
    .await);
    let b = id(&import_csv(&s, "b", "long_hair,3,9999\nvery_long_hair,0,1\nzz_x,0,5\n").await);
    let off = import_form(
        b"long_hidden,0,7\n".to_vec(),
        "off.csv",
        &json!({"name": "off", "format": "csv", "enabled": false}),
    );
    let (st, offv) = import(&s, off).await;
    assert_eq!(st, StatusCode::CREATED);
    let off = id(&offv);
    // 资源库：同名词条与以参考词条为别名的词条
    let assets = seed(&s, 1).await;
    verify(&s, &assets[0], 0, &["long_hair", "hairdo"]).await;
    let hairdo = library_term(&s, "hairdo").await;
    let (st, _) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &format!("/api/terms/{}", hairdo["term_id"]),
            Some(json!({"add_aliases": ["hair_ornament"]})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // 前缀组（count 降序）在前，包含组在后；exclude 不返回；同名的取优先的参考词库（a 在 b 之前）
    let (st, page) = terms(&s, "q=long").await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert_eq!(
        names(&page),
        ["long_sleeves", "long_hair", "very_long_hair"]
    );
    let long_hair = &page["items"][1];
    assert_eq!(long_hair["vocabulary_id"], json!(a));
    assert_eq!(
        long_hair["category"], "general",
        "取 a 的映射，不是 b 的 copyright"
    );
    assert_eq!(
        long_hair["library_term"]["name"], "long_hair",
        "同名的资源库词条"
    );
    assert_eq!(page["items"][2]["vocabulary_id"], json!(b));
    assert_eq!(page["next_cursor"], Value::Null);
    let (_, page) = terms(&s, "q=hair").await;
    assert_eq!(
        names(&page),
        [
            "hair_ornament",
            "blonde_hair",
            "long_hair",
            "short_hair",
            "very_long_hair"
        ],
        "三元组索引的包含组"
    );
    assert_eq!(
        page["items"][0]["library_term"]["name"], "hairdo",
        "以它为别名的资源库词条"
    );
    let (_, page) = terms(&s, "q=_h").await;
    assert_eq!(
        names(&page),
        ["blonde_hair", "long_hair", "short_hair", "very_long_hair"],
        "不足 3 个字符的包含组"
    );
    let (_, page) = terms(&s, "q=rating").await;
    assert!(names(&page).is_empty(), "exclude 不返回");
    let (_, page) = terms(&s, "q=no").await;
    assert_eq!(names(&page), ["nocount"], "没有次数的词条");
    assert_eq!(page["items"][0]["count"], Value::Null);
    // 按分类、按参考词库（可以指定停用的）、limit
    let (_, page) = terms(&s, "q=hair&category=character").await;
    assert_eq!(names(&page), ["short_hair"]);
    let (_, page) = terms(&s, &format!("q=long&vocabulary_id={off}")).await;
    assert_eq!(names(&page), ["long_hidden"]);
    let (_, page) = terms(&s, &format!("q=long_hair&vocabulary_id={b}")).await;
    assert_eq!(page["items"][0]["category"], "copyright");
    let (_, page) = terms(&s, "q=hair&limit=2").await;
    assert_eq!(names(&page), ["hair_ornament", "blonde_hair"]);

    // 浏览：只能一个 vocabulary_id、名称升序、游标
    let (st, p1) = terms(&s, &format!("vocabulary_id={a}&limit=3")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(names(&p1), ["blonde_hair", "hair_ornament", "long_hair"]);
    let cursor = p1["next_cursor"].as_str().unwrap();
    let (_, p2) = terms(&s, &format!("vocabulary_id={a}&limit=3&cursor={cursor}")).await;
    assert_eq!(
        names(&p2),
        ["long_sleeves", "nocount", "short_hair"],
        "exclude 不返回"
    );
    assert_eq!(p2["next_cursor"], Value::Null);
    let (_, p) = terms(&s, &format!("vocabulary_id={a}&category=character")).await;
    assert_eq!(names(&p), ["short_hair"]);

    // q 中的控制字符按空格处理（NUL 曾使三元组索引的 MATCH 表达式无法解析，500）
    let (st, spaced) = terms(&s, "q=long%20hair").await;
    assert_eq!(st, StatusCode::OK);
    assert!(!names(&spaced).is_empty());
    let controls = (0u8..0x20)
        .chain([0x7f])
        .map(|b| format!("%{b:02X}"))
        .chain((0x80u8..0xa0).map(|b| format!("%C2%{b:02X}")));
    for c in controls {
        for (q, want) in [
            (format!("long{c}hair"), names(&spaced)),
            (format!("{c}long{c}hair{c}"), names(&spaced)),
            (c.clone(), Vec::new()),
            (format!("zz{c}zz{c}"), Vec::new()),
        ] {
            let (st, p) = terms(&s, &format!("q={q}")).await;
            assert_eq!(st, StatusCode::OK, "{q}: {p}");
            assert_eq!(names(&p), want, "{q}");
        }
        // 资源库词条的补全同样不出错
        let (st, p) = s.get("/api/terms", &format!("/api/terms?q=a{c}b")).await;
        assert_eq!(st, StatusCode::OK, "{c}: {p}");
    }

    // 400
    for bad in [
        "".to_string(),
        format!("vocabulary_id={a}&vocabulary_id={b}"),
        "vocabulary_id=bad".into(),
        "q=".into(),
        format!("q={}", "x".repeat(201)),
        "q=a&limit=51".into(),
        format!("vocabulary_id={a}&limit=501"),
        format!("vocabulary_id={a}&limit=0"),
        format!("vocabulary_id={a}&cursor=zz"),
        "q=a&category=bogus".into(),
        "q=a&limit=x".into(),
    ] {
        let (st, e) = terms(&s, &bad).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}: {e}");
    }
    // 404：任一 vocabulary_id 不存在（建议与浏览）
    for missing in [
        format!("vocabulary_id={MISSING_ULID}"),
        format!("q=long&vocabulary_id={a}&vocabulary_id={MISSING_ULID}"),
    ] {
        let (st, e) = terms(&s, &missing).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}: {e}");
        assert_eq!(e["error"]["code"], "not_found", "{e}");
    }
    s.stop().await;
    assert_counts_consistent(&s.data_dir);
}

/// 在服务停止期间直接写入一个等价组（等价接口在后续工作包中实现）。
fn write_group(dir: &Path, group: &str, library: &[&str], references: &[(&str, &str)]) {
    let db = rusqlite::Connection::open(dir.join("descrit.sqlite")).unwrap();
    db.execute(
        "INSERT INTO equivalence_groups VALUES (?1, '2026-01-01T00:00:00Z', '2026-01-01T00:00:00Z')",
        [group],
    )
    .unwrap();
    for name in library {
        let n = db
            .execute(
                "INSERT INTO equivalence_members (group_id, term_id) SELECT ?1, term_id FROM terms WHERE name = ?2",
                [group, name],
            )
            .unwrap();
        assert_eq!(n, 1, "{name}");
    }
    for (vocabulary, name) in references {
        let n = db
            .execute(
                "INSERT INTO equivalence_members (group_id, reference_term_id, vrid, near_key)
                 SELECT ?1, rt.reference_term_id, rt.vrid, rt.near_key FROM reference_terms rt
                 JOIN reference_vocabularies v ON v.vrid = rt.vrid WHERE v.name = ?2 AND rt.name = ?3",
                [group, vocabulary, name],
            )
            .unwrap();
        assert_eq!(n, 1, "{vocabulary}/{name}");
    }
}

/// 名称解析在真实 SQLite 上：解析接口的 equivalent_of 与 references、提交时按等价解析、
/// 新词条的分类、Term.equivalence、建议的 library_term 通过等价、提议条目的 in_library 与分类、
/// 模型标签表变化后按名称更新（重启后登记），资源库词条数不变。
#[tokio::test]
async fn name_resolution_and_model_vocabularies_on_sqlite() {
    let (mut s, models) = fake_server().await;
    let assets = seed(&s, 2).await;
    let csv = import_csv(&s, "csv", "gato,0,5\nshared,4,3\nhidden,9,1\n").await;
    verify(&s, &assets[0], 0, &["cat"]).await;
    let model_name = {
        let (_, list) = s.get(LIST, LIST).await;
        list["items"][0]["name"].as_str().unwrap().to_string()
    };
    // 「cat」≡ csv 的「gato」≡ 模型的「alice」
    s.restart_with(|dir| {
        write_group(
            dir,
            MISSING_ULID,
            &["cat"],
            &[("csv", "gato"), (&model_name, "alice")],
        )
    })
    .await;

    // 解析接口：equivalent_of 与 references（已启用、非 exclude、按优先顺序）
    let (st, r) = s
        .post(
            "/api/terms/resolve",
            "/api/terms/resolve",
            json!({"names": ["gato", "hidden", "1girl", "nowhere"]}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(r["items"][0]["equivalent_of"]["name"], "cat");
    assert_eq!(
        r["items"][0]["references"][0]["vocabulary_id"],
        csv["vocabulary_id"]
    );
    assert_eq!(r["items"][0]["references"][0]["category"], "general");
    assert_eq!(r["items"][1]["references"], json!([]), "exclude 不算");
    assert_eq!(
        r["items"][2]["references"][0]["vocabulary_name"],
        json!(model_name)
    );
    assert_eq!(r["items"][2]["equivalent_of"], Value::Null);
    assert_eq!(r["items"][3]["references"], json!([]));

    // 提交：gato 按等价解析为 cat；shared 新建为 character（csv 的映射）
    let r = verify(&s, &assets[1], 0, &["gato", "shared", "nowhere", "1girl"]).await;
    assert_eq!(
        r["baseline"]["content"]["tags"],
        json!(["cat", "shared", "nowhere", "1girl"])
    );
    assert_eq!(r["batch_verdict"], Value::Null);
    assert_eq!(r["baseline"]["review_batch"], Value::Null);
    assert_eq!(library_term(&s, "shared").await["category"], "character");
    assert_eq!(library_term(&s, "nowhere").await["category"], "unknown");

    // Term.equivalence：资源库成员在前，参考成员按优先顺序（模型在前）
    let cat = library_term(&s, "cat").await;
    let members = cat["equivalence"]["members"].as_array().unwrap();
    assert_eq!(members.len(), 3);
    assert_eq!(
        (
            members[0]["kind"].as_str(),
            members[0]["term"]["name"].as_str()
        ),
        (Some("library"), Some("cat"))
    );
    assert_eq!(members[0]["usage"], 2);
    assert_eq!(members[1]["reference_term"]["name"], "alice");
    assert_eq!(members[2]["reference_term"]["name"], "gato");
    assert_eq!(cat["deprecated"], false);

    // 建议：通过等价得到 library_term
    let (_, page) = terms(&s, "q=gat").await;
    assert_eq!(page["items"][0]["library_term"]["name"], "cat");

    // 提议条目：in_library 与分类（不是资源库词条时取自模型的参考词库）
    s.json(
        Method::PATCH,
        "/api/settings",
        "/api/settings",
        Some(json!({"autofill": {"tags": null, "rating": null}})),
    )
    .await;
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": [&assets[0]]},
                   "runs": [{"type": "tagger", "provider": "builtin:wd14", "model_id": TEST_MODEL, "kinds": ["tags"]}]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    let (_, list) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("/api/assets/{}/proposals", assets[0]),
        )
        .await;
    let entries = list["items"][0]["entries"].as_array().unwrap();
    let entry = |tag: &str| entries.iter().find(|e| e["tag"] == tag).unwrap().clone();
    // 模型的 alice 与 cat 等价：提供方输出解析为 cat，已在基准中，不进入提议
    assert!(
        entries
            .iter()
            .all(|e| e["tag"] != "alice" && e["tag"] != "cat"),
        "{entries:?}"
    );
    assert_eq!(
        (
            entry("1girl")["in_library"].clone(),
            entry("1girl")["category"].clone()
        ),
        (json!(true), json!("general"))
    );
    assert_eq!(
        (
            entry("solo")["in_library"].clone(),
            entry("solo")["category"].clone()
        ),
        (json!(false), json!("general")),
        "不是资源库词条：分类取自模型的参考词库"
    );

    // 模型标签表变化：重启后（启动时登记）按名称更新；资源库词条数不变
    let count_terms = |dir: &Path| -> i64 {
        rusqlite::Connection::open(dir.join("descrit.sqlite"))
            .unwrap()
            .query_row("SELECT COUNT(*) FROM terms", [], |r| r.get(0))
            .unwrap()
    };
    let before = {
        let (_, page) = terms(
            &s,
            &format!("vocabulary_id={}", {
                let (_, list) = s.get(LIST, LIST).await;
                list["items"][0]["vocabulary_id"]
                    .as_str()
                    .unwrap()
                    .to_string()
            }),
        )
        .await;
        page
    };
    let id_of = |page: &Value, name: &str| {
        page["items"]
            .as_array()
            .unwrap()
            .iter()
            .find(|i| i["name"] == name)
            .map(|i| i["reference_term_id"].clone())
    };
    models.update(|m| {
        let model = m.models.get_mut(TEST_MODEL).unwrap();
        model.table.sha256 = "c".repeat(64);
        model.info.tags_sha256 = Some("c".repeat(64));
        model
            .table
            .tags
            .retain(|t| t.name != "smile" && t.name != "alice");
        model.table.tags.push(descrit_app::TableTag {
            name: "added".into(),
            category: TagCategory::General,
            verbatim: false,
            count: Some(1),
        });
        model.scores.truncate(model.table.tags.len());
    });
    let mut terms_before = 0;
    s.restart_with(|dir| terms_before = count_terms(dir)).await;
    let (_, list) = s.get(LIST, LIST).await;
    let model = list["items"][0].clone();
    let (_, after) = terms(&s, &format!("vocabulary_id={}", id(&model))).await;
    assert_eq!(
        id_of(&after, "1girl"),
        id_of(&before, "1girl"),
        "仍存在的名称保留 ID"
    );
    assert_eq!(id_of(&after, "smile"), None);
    assert!(id_of(&after, "added").is_some());
    assert_eq!(model["term_count"], 6);
    // 模型的 alice 消失：等价组里它的成员一并移除，组仍有 cat 与 gato
    let cat = library_term(&s, "cat").await;
    assert_eq!(cat["equivalence"]["members"].as_array().unwrap().len(), 2);
    // 重新扫描不改变什么
    let (st, m) = s
        .post("/api/models/rescan", "/api/models/rescan", json!({}))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        m["items"][0]["reference_vocabulary_id"],
        model["vocabulary_id"]
    );
    s.stop().await;
    assert_eq!(count_terms(&s.data_dir), terms_before, "资源库词条数不变");
    assert_counts_consistent(&s.data_dir);
}

/// 资源库词条的全部名称（浏览，含已弃用的）。
async fn library_names(s: &TestServer) -> BTreeSet<String> {
    let (st, page) = s
        .get(
            "/api/terms",
            "/api/terms?sort=name&include_deprecated=true&limit=500",
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{page}");
    assert!(page["next_cursor"].is_null());
    names(&page).into_iter().collect()
}

async fn annotate(s: &TestServer, ids: &[String], run: Value) -> Value {
    let mut run = run;
    run["type"] = json!("tagger");
    run["provider"] = json!("builtin:wd14");
    run["model_id"] = json!(TEST_MODEL);
    let (st, job) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": ids}, "runs": [run]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "done", "{job}");
    job
}

/// 提供方输出的解析在真实 SQLite 上（FakeModels）：登记模型（7 个名称）后资源库没有词条；对 3 张图标注（自动填充 tags）后，资源库
/// 的词条恰好是写进基准的不同名称，分类与特征取自模型的参考词库；verified 的资源只产生提议，提议中的名称不建词条；
/// 接受提议时新建的词条分类取自该模型的参考词库（即使它已停用），不在任何参考词库中的名称为 unknown。
#[tokio::test]
async fn model_tags_do_not_flood_the_library_on_sqlite() {
    let (mut s, _models) = fake_server().await;
    let (_, list) = s.get(LIST, LIST).await;
    let model = list["items"][0].clone();
    assert_eq!(
        (
            &model["origin"]["kind"],
            &model["enabled"],
            &model["term_count"]
        ),
        (&json!("model"), &json!(true), &json!(7))
    );
    assert!(library_names(&s).await.is_empty(), "登记模型不建资源库词条");
    let assets = seed(&s, 3).await;
    // 自动填充：general ≥ 0.05、character ≥ 0.85（bob 0.5 不在其中）
    annotate(&s, &assets, json!({"general_threshold": 0.05})).await;
    let mut written = BTreeSet::new();
    for a in &assets {
        let (_, b) = s
            .get(
                "/api/assets/{asset_id}/baseline",
                &format!("/api/assets/{a}/baseline"),
            )
            .await;
        assert_eq!(b["review_state"], "draft");
        for t in b["content"]["tags"].as_array().unwrap() {
            written.insert(t.as_str().unwrap().to_string());
        }
    }
    let expected: BTreeSet<String> = ["1girl", "solo", "long_hair", "smile", "^_^", "alice"]
        .map(String::from)
        .into();
    assert_eq!(written, expected);
    assert_eq!(library_names(&s).await, written, "恰好是写进基准的名称");
    for (name, category) in [
        ("alice", "character"),
        ("1girl", "general"),
        ("^_^", "general"),
    ] {
        assert_eq!(library_term(&s, name).await["category"], category, "{name}");
    }
    assert_eq!(library_term(&s, "^_^").await["traits"], json!(["verbatim"]));
    assert_eq!(library_term(&s, "1girl").await["traits"], json!([]));

    // verified 的资源只产生提议：bob（character 0.5 ≥ 0.4）进入提议，不建词条
    let (_, b) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{}/baseline", assets[0]),
        )
        .await;
    let content = b["content"].clone();
    let rev = b["revision"].as_u64().unwrap();
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{}/baseline", assets[0]),
            json!({"action": "verify", "expected_revision": rev, "content": content}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    annotate(
        &s,
        &assets[..1],
        json!({"general_threshold": 0.05, "character_threshold": 0.4, "kinds": ["tags"]}),
    )
    .await;
    let (_, proposals) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("/api/assets/{}/proposals", assets[0]),
        )
        .await;
    let entries = proposals["items"][0]["entries"].as_array().unwrap();
    let bob = entries.iter().find(|e| e["tag"] == "bob").unwrap();
    assert_eq!(
        (&bob["in_library"], &bob["category"], &bob["resolution"]),
        (&json!(false), &json!("character"), &json!("open"))
    );
    assert_eq!(library_names(&s).await, written, "提议中的名称不建词条");

    // 接受提议（verify 的内容含 bob）：分类取自该模型的参考词库，即使它已停用；不在任何参考词库中的为 unknown
    let (st, _) = patch(&s, &id(&model), json!({"enabled": false})).await;
    assert_eq!(st, StatusCode::OK);
    let (_, b) = s
        .get(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{}/baseline", assets[0]),
        )
        .await;
    let mut content = b["content"].clone();
    let tags = content["tags"].as_array_mut().unwrap();
    tags.push(json!("bob"));
    tags.push(json!("not_in_any_vocabulary"));
    let rev = b["revision"].as_u64().unwrap();
    let (st, r) = s
        .post(
            "/api/assets/{asset_id}/baseline",
            &format!("/api/assets/{}/baseline", assets[0]),
            json!({"action": "verify", "expected_revision": rev, "content": content}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{r}");
    assert_eq!(library_term(&s, "bob").await["category"], "character");
    assert_eq!(
        library_term(&s, "not_in_any_vocabulary").await["category"],
        "unknown"
    );
    let mut now = written.clone();
    now.extend(["bob".to_string(), "not_in_any_vocabulary".to_string()]);
    assert_eq!(library_names(&s).await, now);
    s.stop().await;
    assert_counts_consistent(&s.data_dir);
}

/// 模型标签表中超过 i64::MAX 的次数按没有次数处理（此前在 SQLite 上登记失败，服务无法启动）；恰好
/// i64::MAX 的照常保存；其余模型照常登记。
#[tokio::test]
async fn model_tag_table_counts_beyond_i64_on_sqlite() {
    use descrit_app::testing::fake_model;
    let rating = descrit_domain::RatingScores {
        general: 0.8,
        sensitive: 0.1,
        questionable: 0.05,
        explicit: 0.05,
    };
    let mut a = fake_model(
        "wd-a",
        &[
            ("x", TagCategory::General, 0.9),
            ("y", TagCategory::General, 0.9),
        ],
        rating,
    );
    a.table.tags[0].count = Some(u64::MAX);
    a.table.tags[1].count = Some(i64::MAX as u64);
    let b = fake_model("wd-bb", &[("z", TagCategory::Character, 0.9)], rating);
    let mut s = TestServer::start_with(Options {
        models: Some(Arc::new(FakeModels::with_models(vec![a, b]))),
        ..Options::default()
    })
    .await;
    let (_, list) = s.get(LIST, LIST).await;
    let items = list["items"].as_array().unwrap();
    assert_eq!(
        items
            .iter()
            .map(|v| (
                v["name"].as_str().unwrap(),
                v["term_count"].as_u64().unwrap()
            ))
            .collect::<Vec<_>>(),
        [("wd-a", 2), ("wd-bb", 1)]
    );
    let (st, page) = terms(&s, &format!("vocabulary_id={}&limit=10", id(&items[0]))).await;
    assert_eq!(st, StatusCode::OK, "{page}");
    let counts: Vec<(String, Value)> = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| (t["name"].as_str().unwrap().to_string(), t["count"].clone()))
        .collect();
    assert_eq!(
        counts,
        [
            ("x".to_string(), Value::Null),
            ("y".to_string(), json!(i64::MAX))
        ]
    );
    s.stop().await;
    assert_counts_consistent(&s.data_dir);
}

/// 模型标签表更新时消失的名称带走等价成员（组只剩一个成员时解散），资源库词条的 `Term.equivalence`
/// 随之变化，推送 `terms.changed`；只改次数的更新不推送。
#[tokio::test]
async fn model_tag_table_update_that_removes_equivalence_members_pushes_terms_changed() {
    let (mut s, models) = fake_server().await;
    let (_, list) = s.get(LIST, LIST).await;
    let vocabulary = id(&list["items"][0]);
    let (_, page) = terms(&s, &format!("vocabulary_id={vocabulary}&limit=50")).await;
    let smile = page["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|i| i["name"] == "smile")
        .unwrap()["reference_term_id"]
        .clone();
    let (st, t) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": "grin", "category": "general"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    let (st, g) = s
        .post(
            "/api/equivalences",
            "/api/equivalences",
            json!({"a": {"kind": "library", "term_id": t["term_id"]},
                   "b": {"kind": "reference", "reference_term_id": smile}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{g}");
    assert!(library_term(&s, "grin").await["equivalence"].is_object());
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();
    let update = |sha: char, f: fn(&mut descrit_app::testing::FakeModel)| {
        models.update(|m| {
            let model = m.models.get_mut(TEST_MODEL).unwrap();
            model.table.sha256 = sha.to_string().repeat(64);
            model.info.tags_sha256 = Some(sha.to_string().repeat(64));
            f(model);
        });
    };
    let rescan = || s.post("/api/models/rescan", "/api/models/rescan", json!({}));
    // 只改次数：不推送 terms.changed
    update('d', |m| m.table.tags[0].count = Some(1));
    assert_eq!(rescan().await.0, StatusCode::OK);
    let seen = events
        .collect_until(|e| {
            e.iter()
                .any(|x| x["type"] == "reference_vocabularies.changed")
        })
        .await;
    events.assert_quiet(Duration::from_millis(300)).await;
    assert!(
        seen.iter().all(|e| e["type"] != "terms.changed"),
        "{seen:?}"
    );
    // smile 消失：等价成员随之移除、组解散
    update('e', |m| {
        m.table.tags.retain(|t| t.name != "smile");
        m.scores.truncate(m.table.tags.len());
    });
    assert_eq!(rescan().await.0, StatusCode::OK);
    events
        .collect_until(|e| e.iter().any(|x| x["type"] == "terms.changed"))
        .await;
    assert!(
        library_term(&s, "grin").await["equivalence"].is_null(),
        "组只剩一个成员，解散"
    );
    drop(events);
    s.stop().await;
    assert_counts_consistent(&s.data_dir);
}
