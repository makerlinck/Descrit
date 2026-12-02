//! 契约测试：提示词预设与调用记录。LLM 与区域提供方指向本机的 mock 服务器（descrit-llm 的 mock），经真实的
//! HTTP 客户端访问；响应体按契约 schema 校验。

mod common;

use std::sync::Arc;

use common::*;
use descrit_app::testing::FakeModels;
use descrit_domain::prompt::desc;
use descrit_domain::sha256_of;
use descrit_llm::mock::{LlmScenario, MOCK_REASONING, MockLlm, MockRegion};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const PURPOSES: &str = "/api/prompts/purposes";
const PROMPTS: &str = "/api/prompts";
const PROMPT_ONE: &str = "/api/prompts/{preset_id}";
const PROMPT_VERSIONS: &str = "/api/prompts/{preset_id}/versions";
const ITEM_CALLS: &str = "/api/jobs/{job_id}/items/{item_key}/calls";
const ASSET_CALLS: &str = "/api/assets/{asset_id}/calls";
const CALL_ONE: &str = "/api/calls/{call_id}";
const CALL_IMAGE: &str = "/api/calls/{call_id}/images/{index}";
const ANNOTATE: &str = "/api/annotate";

const BUILTIN: &str = "builtin:acquire.description";
const MISSING_ULID: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const LLM_ID: &str = "llm:local/m";
const REGION_ID: &str = "region:la";
const SECRET: &str = "sk-calls-secret-0123456789";

async fn server() -> TestServer {
    TestServer::start_with(Options {
        models: Some(Arc::new(FakeModels::default())),
        fetch: descrit_runtime::FetchSettings {
            proxy: descrit_net::ProxySetting::Disabled,
            ..Default::default()
        },
        ..Options::default()
    })
    .await
}

/// LLM 提供方 `local`（凭据 `lk`），一个 key 为 `m` 的模型。
async fn llm_provider(s: &TestServer, mock: &MockLlm, model: &str) {
    let (st, v) = s
        .json(
            Method::PUT,
            "/api/llm/providers/{name}",
            "/api/llm/providers/local",
            Some(json!({
                "protocol": "openai",
                "base_url": mock.openai_base_url(),
                "credential": "lk",
                "concurrency": 2,
                "timeout_seconds": 30,
                "models": [{"key": "m", "model": model}]
            })),
        )
        .await;
    assert!(st.is_success(), "{v}");
}

async fn setup(s: &TestServer, llm: &MockLlm, region: &MockRegion) {
    let (st, v) = s
        .json(
            Method::PUT,
            "/api/credentials/{name}",
            "/api/credentials/lk",
            Some(json!({"secret": SECRET})),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    llm_provider(s, llm, "mock/reasoning").await;
    let (st, v) = s
        .json(
            Method::PUT,
            "/api/region/providers/{name}",
            "/api/region/providers/la",
            Some(json!({"base_url": region.base_url(), "timeout_seconds": 30})),
        )
        .await;
    assert!(st.is_success(), "{v}");
}

/// 导入一张 EXIF 方向为 6（顺时针 90°）的 JPEG，返回 asset_id 与导入任务。
async fn seed_rotated(s: &TestServer) -> (String, Value) {
    write(
        &s.import_root.join("m4b/rotated.jpg"),
        &jpeg(96, 40, 7, Some(6)),
    );
    let job = s.import_dir(&s.import_root.join("m4b")).await;
    assert_eq!(job["result"]["added"], 1, "{job}");
    let assets = s.assets(json!({})).await;
    (assets[0]["asset_id"].as_str().unwrap().to_string(), job)
}

async fn annotate(s: &TestServer, ids: &[&str], runs: Value) -> (StatusCode, Value) {
    s.post(
        ANNOTATE,
        ANNOTATE,
        json!({"selection": {"kind": "ids", "ids": ids}, "runs": runs}),
    )
    .await
}

async fn run(s: &TestServer, ids: &[&str], runs: Value) -> Value {
    let (st, job) = annotate(s, ids, runs).await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    s.wait_job(job["job_id"].as_str().unwrap()).await
}

fn description(prompt: Option<Value>) -> Value {
    let mut run = json!({"type": "description", "provider": LLM_ID});
    if let Some(p) = prompt {
        run["prompt"] = p;
    }
    run
}

fn watermark() -> Value {
    json!({"type": "region", "provider": REGION_ID,
           "queries": {"localizable_terms": false, "fixed": ["watermark"]}})
}

async fn item_calls(s: &TestServer, job: &str, item: &str) -> (StatusCode, Value) {
    s.get(ITEM_CALLS, &format!("/api/jobs/{job}/items/{item}/calls"))
        .await
}

/// 重新生成的图像：状态码、`X-Descrit-Image-Match`、`Cache-Control` 与字节。
async fn image(s: &TestServer, call: &str, index: &str) -> (StatusCode, Option<String>, Vec<u8>) {
    let res = s
        .req(Method::GET, &format!("/api/calls/{call}/images/{index}"))
        .send()
        .await
        .unwrap();
    let status = res.status();
    let header = |name: &str| {
        res.headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_string())
    };
    let matches = header("x-descrit-image-match");
    let content_type = header("content-type");
    let cache = header("cache-control");
    let bytes = res.bytes().await.unwrap().to_vec();
    if status.is_success() {
        assert_eq!(content_type.as_deref(), Some("image/jpeg"));
        assert_eq!(cache.as_deref(), Some("no-store"));
        contract().check_response(&Method::GET, CALL_IMAGE, status, None);
    } else {
        let body: Value = serde_json::from_slice(&bytes).unwrap();
        contract().check_response(&Method::GET, CALL_IMAGE, status, Some(&body));
    }
    (status, matches, bytes)
}

#[tokio::test]
async fn prompt_presets_are_managed() {
    let mut server = server().await;
    let s = &server;
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();

    let (st, v) = s.get(PURPOSES, PURPOSES).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        v["items"],
        json!([{
            "purpose": "acquire.description",
            "builtin_preset": BUILTIN,
            "prompt_version": "desc.v2",
            "output_contract": desc::OUTPUT_CONTRACT,
        }])
    );
    let (st, v) = s.get(PROMPTS, PROMPTS).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["items"].as_array().unwrap().len(), 1);
    assert_eq!(v["items"][0]["name"], "默认");
    assert_eq!(
        v["items"][0]["latest"]["sha256"],
        sha256_of(desc::BUILTIN_BODY.as_bytes())
    );
    let (st, _) = s.get(PROMPTS, "/api/prompts?purpose=other").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, v) = s.get(PROMPT_ONE, &format!("/api/prompts/{BUILTIN}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["builtin"], true);
    assert_eq!(v["versions"][0]["body"], desc::BUILTIN_BODY);
    assert_eq!(v["versions"][0]["created_at"], Value::Null);

    // 新建
    let (st, mine) = s
        .post(
            PROMPTS,
            PROMPTS,
            json!({"purpose": "acquire.description", "name": " Mine ", "body": "Line one.\r\nLine two.  "}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{mine}");
    assert_eq!(mine["name"], "Mine");
    assert_eq!(mine["versions"][0]["version"], 1);
    assert_eq!(mine["versions"][0]["body"], "Line one.\nLine two.");
    let id = mine["preset_id"].as_str().unwrap().to_string();
    let seen = ev
        .collect_until(|e| e.iter().any(|e| e["type"] == "prompts.changed"))
        .await;
    assert!(seen.iter().any(|e| e["type"] == "prompts.changed"));
    for (body, status, path) in [
        (
            json!({"purpose": "acquire.description", "name": "", "body": "x"}),
            StatusCode::BAD_REQUEST,
            Some("name"),
        ),
        (
            json!({"purpose": "acquire.description", "name": "x", "body": " "}),
            StatusCode::BAD_REQUEST,
            Some("body"),
        ),
        (
            json!({"purpose": "acquire.description", "name": "x", "body": "a\u{1}b"}),
            StatusCode::BAD_REQUEST,
            Some("body"),
        ),
        (
            json!({"purpose": "other", "name": "x", "body": "x"}),
            StatusCode::BAD_REQUEST,
            None,
        ),
        (
            json!({"purpose": "acquire.description", "name": "x", "body": "x", "extra": 1}),
            StatusCode::BAD_REQUEST,
            None,
        ),
        (
            json!({"purpose": "acquire.description", "name": "Mine", "body": "x"}),
            StatusCode::CONFLICT,
            None,
        ),
        (
            json!({"purpose": "acquire.description", "name": "默认", "body": "x"}),
            StatusCode::CONFLICT,
            None,
        ),
    ] {
        let (st, v) = s.post(PROMPTS, PROMPTS, body.clone()).await;
        assert_eq!(st, status, "{body} {v}");
        if let Some(path) = path {
            assert_eq!(v["error"]["details"]["path"], path, "{v}");
        }
    }
    let (st, other) = s
        .post(
            PROMPTS,
            PROMPTS,
            json!({"purpose": "acquire.description", "name": "Another", "body": "Other."}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let (_, list) = s
        .get(PROMPTS, "/api/prompts?purpose=acquire.description")
        .await;
    let names: Vec<_> = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|p| p["name"].as_str().unwrap())
        .collect();
    assert_eq!(names, ["默认", "Another", "Mine"]);

    // 读取、改名
    let one = |p: &str| format!("/api/prompts/{p}");
    for missing in [MISSING_ULID, "not-an-id", "builtin:other"] {
        let (st, _) = s.get(PROMPT_ONE, &one(missing)).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{missing}");
    }
    let (st, v) = s
        .json(
            Method::PATCH,
            PROMPT_ONE,
            &one(&id),
            Some(json!({"name": "Mine 2"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["name"], "Mine 2");
    assert_eq!(v["versions"].as_array().unwrap().len(), 1);
    for (target, body, status) in [
        (
            BUILTIN.to_string(),
            json!({"name": "x"}),
            StatusCode::CONFLICT,
        ),
        (id.clone(), json!({"name": "Another"}), StatusCode::CONFLICT),
        (id.clone(), json!({"name": "\t"}), StatusCode::BAD_REQUEST),
        (
            MISSING_ULID.to_string(),
            json!({"name": "x"}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (st, v) = s
            .json(Method::PATCH, PROMPT_ONE, &one(&target), Some(body))
            .await;
        assert_eq!(st, status, "{target} {v}");
    }
    let (st, _) = s
        .json(
            Method::PATCH,
            PROMPT_ONE,
            "/api/prompts/purposes",
            Some(json!({"name": "x"})),
        )
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 版本
    let versions = |p: &str| format!("/api/prompts/{p}/versions");
    let (st, v) = s
        .post(
            PROMPT_VERSIONS,
            &versions(&id),
            json!({"body": "Line one.\nLine two.\n"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "与最新版本相同：{v}");
    assert_eq!(v["versions"].as_array().unwrap().len(), 1);
    let (st, v) = s
        .post(
            PROMPT_VERSIONS,
            &versions(&id),
            json!({"body": "Version two."}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["versions"][0]["version"], 2);
    assert_eq!(v["versions"][1]["version"], 1);
    assert_eq!(v["versions"][0]["sha256"], sha256_of(b"Version two."));
    for (target, body, status) in [
        (
            BUILTIN.to_string(),
            json!({"body": "x"}),
            StatusCode::CONFLICT,
        ),
        (id.clone(), json!({"body": ""}), StatusCode::BAD_REQUEST),
        (
            MISSING_ULID.to_string(),
            json!({"body": "x"}),
            StatusCode::NOT_FOUND,
        ),
    ] {
        let (st, v) = s.post(PROMPT_VERSIONS, &versions(&target), body).await;
        assert_eq!(st, status, "{target} {v}");
    }
    let (_, list) = s.get(PROMPTS, PROMPTS).await;
    let latest = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["preset_id"] == id.as_str())
        .unwrap()["latest"]
        .clone();
    assert_eq!(latest["version"], 2);

    // 删除
    let (st, _) = s
        .json(Method::DELETE, PROMPT_ONE, &one(BUILTIN), None)
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    let (st, _) = s.json(Method::DELETE, PROMPT_ONE, &one(&id), None).await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = s.json(Method::DELETE, PROMPT_ONE, &one(&id), None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s
        .json(Method::DELETE, PROMPT_ONE, "/api/prompts/purposes", None)
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 运行标注时引用不存在的预设或版本：400（details.path 为 runs[i].prompt）
    let llm = MockLlm::start().unwrap();
    let region = MockRegion::start().unwrap();
    setup(s, &llm, &region).await;
    let (asset, _) = seed_rotated(s).await;
    let other_id = other["preset_id"].as_str().unwrap();
    for (prompt, path) in [
        (json!({"preset": id}), "runs[1].prompt"),
        (json!({"preset": other_id, "version": 2}), "runs[1].prompt"),
        (json!({"preset": BUILTIN, "version": 2}), "runs[1].prompt"),
        (json!({"preset": "bogus"}), "runs[1].prompt"),
    ] {
        let (st, v) = annotate(
            s,
            &[&asset],
            json!([watermark(), description(Some(prompt.clone()))]),
        )
        .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{prompt} {v}");
        assert_eq!(v["error"]["details"]["path"], path, "{v}");
    }
    let (st, v) = annotate(
        s,
        &[&asset],
        json!([description(Some(
            json!({"preset": other_id, "version": 1, "x": 1})
        ))]),
    )
    .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
    drop(ev);
    server.stop().await;
}

#[tokio::test]
async fn calls_are_recorded_and_served() {
    let mut server = server().await;
    let s = &server;
    let llm = MockLlm::start().unwrap();
    let region = MockRegion::start().unwrap();
    setup(s, &llm, &region).await;
    let (asset, import) = seed_rotated(s).await;
    let (st, preset) = s
        .post(
            PROMPTS,
            PROMPTS,
            json!({"purpose": "acquire.description", "name": "Mine", "body": "Describe the picture."}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let preset_id = preset["preset_id"].as_str().unwrap().to_string();

    let first = run(
        s,
        &[&asset],
        json!([watermark(), description(Some(json!({"preset": preset_id})))]),
    )
    .await;
    assert_eq!(first["status"], "done", "{first}");
    assert_eq!(first["progress"]["done"], 1, "{first}");
    let first_id = first["job_id"].as_str().unwrap().to_string();

    // 任务项的各步：都是本任务的记录
    let (st, v) = item_calls(s, &first_id, &asset).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let steps = v["items"].as_array().unwrap();
    assert_eq!(steps.len(), 2);
    assert_eq!(
        (steps[0]["step"].as_str(), steps[1]["step"].as_str()),
        (Some("region"), Some("description"))
    );
    for step in steps {
        assert_eq!(step["state"], "current", "{step}");
        assert_eq!(step["call"]["outcome"], "ok", "{step}");
        assert_eq!(step["call"]["job_id"], first_id.as_str());
        assert_eq!(step["call"]["attempt_count"], 1);
        assert_eq!(
            step["call"]["proposal_ids"].as_array().unwrap().len(),
            1,
            "{step}"
        );
    }
    let (st, by_asset) = s
        .get(ASSET_CALLS, &format!("/api/assets/{asset}/calls"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(by_asset["items"][0], steps[0]["call"]);
    assert_eq!(by_asset["items"][1], steps[1]["call"]);
    // 提议与记录对应
    let (_, proposals) = s
        .get(
            "/api/assets/{asset_id}/proposals",
            &format!("/api/assets/{asset}/proposals"),
        )
        .await;
    let nl = proposals["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == "nl")
        .unwrap()
        .clone();
    assert_eq!(steps[1]["call"]["proposal_ids"], json!([nl["proposal_id"]]));
    assert_eq!(
        nl["prompt"],
        json!({"preset": preset_id, "name": "Mine", "version": 1,
               "sha256": sha256_of(b"Describe the picture."), "prompt_version": "desc.v2"})
    );

    // 完整的记录：请求体中图像换成占位，思考链分开，没有凭据与图像数据
    let region_call = steps[0]["call"]["call_id"].as_str().unwrap().to_string();
    let desc_call = steps[1]["call"]["call_id"].as_str().unwrap().to_string();
    let (st, record) = s.get(CALL_ONE, &format!("/api/calls/{desc_call}")).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(record["prompt"]["name"], "Mine");
    assert_eq!(
        record["prompt"]["body_length"],
        "Describe the picture.".len()
    );
    let attempt = &record["attempts"][0];
    assert_eq!(attempt["kind"], "initial");
    assert_eq!(attempt["response"]["status"], 200);
    assert!(
        attempt["request"]["url"]
            .as_str()
            .unwrap()
            .starts_with(&llm.openai_base_url())
    );
    let body = attempt["request"]["body"].as_str().unwrap();
    assert!(body.contains(r#"{"$image":0}"#), "{body}");
    let sent: Value = serde_json::from_str(body).unwrap();
    assert_eq!(
        sent["messages"][0]["content"],
        format!("Describe the picture.\n{}", desc::OUTPUT_CONTRACT)
    );
    let extracted = &attempt["extracted"];
    assert_eq!(extracted["reasoning"], MOCK_REASONING[0]);
    assert_eq!(extracted["verdict"], "ok");
    assert!(extracted["content"].as_str().unwrap().contains("\"nl\""));
    let image0 = &record["images"][0];
    assert_eq!(image0["index"], 0);
    assert_eq!(image0["media_type"], "image/jpeg");
    // EXIF 方向 6：发送的图像是校正之后的（宽高互换）
    assert_eq!(
        (image0["width"].as_u64(), image0["height"].as_u64()),
        (Some(40), Some(96))
    );
    for (what, r) in [
        ("description", &record),
        (
            "region",
            &s.get(CALL_ONE, &format!("/api/calls/{region_call}"))
                .await
                .1,
        ),
    ] {
        let text = r.to_string();
        assert!(!text.contains(SECRET), "{what}: {text}");
        assert!(!text.contains("base64"), "{what}: {text}");
        assert!(
            !text.to_lowercase().contains("authorization"),
            "{what}: {text}"
        );
        assert!(!text.contains("/9j/"), "{what}: JPEG 的 base64 开头");
    }

    // 重新生成的图像与当时发送的相同（按 EXIF 方向校正）
    let (st, matches, bytes) = image(s, &desc_call, "0").await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(matches.as_deref(), Some("match"));
    assert_eq!(
        sha256_of(&bytes),
        record["images"][0]["sha256"].as_str().unwrap()
    );
    let decoded = image::load_from_memory(&bytes).unwrap();
    assert_eq!((decoded.width(), decoded.height()), (40, 96));
    let (st, matches, _) = image(s, &region_call, "0").await;
    assert_eq!((st, matches.as_deref()), (StatusCode::OK, Some("match")));
    for (call, index) in [
        (desc_call.as_str(), "1"),
        (desc_call.as_str(), "x"),
        (desc_call.as_str(), "-1"),
        (MISSING_ULID, "0"),
        ("nope", "0"),
    ] {
        let (st, _, _) = image(s, call, index).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{call} {index}");
    }

    // 只运行画面描述：这一步的记录被替换，区域一步仍是第一个任务的
    let second = run(s, &[&asset], json!([description(None)])).await;
    let second_id = second["job_id"].as_str().unwrap().to_string();
    let (_, v) = item_calls(s, &first_id, &asset).await;
    assert_eq!(v["items"][0]["state"], "current");
    assert_eq!(
        v["items"][1],
        json!({"step": "description", "state": "superseded", "call": null, "superseded_by": second_id})
    );
    let (_, v) = item_calls(s, &second_id, &asset).await;
    assert_eq!(
        v["items"].as_array().unwrap().len(),
        1,
        "只含本任务的步骤：{v}"
    );
    assert_eq!(v["items"][0]["state"], "current");
    let (st, _) = s.get(CALL_ONE, &format!("/api/calls/{desc_call}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND, "已被覆盖");
    let (st, _, _) = image(s, &desc_call, "0").await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // 凭据无效：失败的记录；回复体中回显的凭据被替换
    llm_provider(s, &llm, "mock/auth").await;
    let third = run(s, &[&asset], json!([description(None)])).await;
    assert_eq!(third["status"], "failed", "{third}");
    let third_id = third["job_id"].as_str().unwrap().to_string();
    let (_, v) = item_calls(s, &third_id, &asset).await;
    let summary = &v["items"][0]["call"];
    assert_eq!(summary["outcome"], "failed", "{v}");
    assert_eq!(summary["error"]["code"], "llm_unavailable", "{v}");
    assert_eq!(summary["proposal_ids"], json!([]));
    let (_, record) = s
        .get(
            CALL_ONE,
            &format!("/api/calls/{}", summary["call_id"].as_str().unwrap()),
        )
        .await;
    assert_eq!(record["attempts"][0]["response"]["status"], 401);
    let text = record.to_string();
    assert!(!text.contains(SECRET), "{text}");
    assert!(
        record["attempts"][0]["response"]["body"]
            .as_str()
            .unwrap()
            .contains("***"),
        "{record}"
    );
    let (_, v) = item_calls(s, &second_id, &asset).await;
    assert_eq!(v["items"][0]["state"], "superseded");

    // 不存在：404；非标注任务：空列表
    let (st, _) = item_calls(s, MISSING_ULID, &asset).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = item_calls(s, &first_id, &"0".repeat(64)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let import_id = import["job_id"].as_str().unwrap();
    let (_, items) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{import_id}/items"),
        )
        .await;
    let key = items["items"][0]["item_key"].as_str().unwrap();
    let encoded: String = key
        .bytes()
        .map(|b| {
            if b.is_ascii_alphanumeric() || b == b'.' {
                (b as char).to_string()
            } else {
                format!("%{b:02X}")
            }
        })
        .collect();
    let (st, v) = item_calls(s, import_id, &encoded).await;
    assert_eq!((st, v["items"].clone()), (StatusCode::OK, json!([])));

    // 资源在回收站中：照常返回；被清除：404，记录一并删除
    let (st, _) = s
        .post(
            "/api/assets/trash",
            "/api/assets/trash",
            json!({"selection": {"kind": "ids", "ids": [asset]}}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (st, v) = s
        .get(ASSET_CALLS, &format!("/api/assets/{asset}/calls"))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["items"].as_array().unwrap().len(), 2);
    let (st, _, _) = image(s, &region_call, "0").await;
    assert_eq!(st, StatusCode::OK, "回收站中的资源照常重新生成");
    let (st, job) = s
        .post("/api/trash/empty", "/api/trash/empty", json!({}))
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    s.wait_job(job["job_id"].as_str().unwrap()).await;
    let (st, _) = s
        .get(ASSET_CALLS, &format!("/api/assets/{asset}/calls"))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _) = s.get(CALL_ONE, &format!("/api/calls/{region_call}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = image(s, &region_call, "0").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (_, v) = item_calls(s, &first_id, &asset).await;
    assert!(
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .all(|i| i["state"] == "none"),
        "{v}"
    );
    assert!(
        llm.stats().shape_errors().is_empty(),
        "{:?}",
        llm.stats().shape_errors()
    );
    server.stop().await;
}

/// 预设在任务开始执行之前被删除：任务整体失败（prompt_not_found），不能重试。
#[tokio::test]
async fn deleted_preset_fails_the_job() {
    let mut server = server().await;
    let s = &server;
    let llm = MockLlm::start().unwrap();
    let region = MockRegion::start().unwrap();
    setup(s, &llm, &region).await;
    let (asset, _) = seed_rotated(s).await;
    let (_, preset) = s
        .post(
            PROMPTS,
            PROMPTS,
            json!({"purpose": "acquire.description", "name": "Gone", "body": "Soon deleted."}),
        )
        .await;
    let preset_id = preset["preset_id"].as_str().unwrap().to_string();
    // 一个不返回的标注任务在执行（标注任务之间互斥）：之后提交的引用预设的任务排队；删除预设，再取消前一个任务
    llm_provider(s, &llm, "mock/hang").await;
    let (st, blocker) = annotate(s, &[&asset], json!([description(None)])).await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let blocker = blocker["job_id"].as_str().unwrap().to_string();
    s.poll_job(&blocker, |j| j["status"] == "running").await;
    let (st, job) = annotate(
        s,
        &[&asset],
        json!([description(Some(
            json!({"preset": preset_id, "version": 1})
        ))]),
    )
    .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    assert_eq!(job["status"], "queued", "{job}");
    let (st, _) = s
        .json(
            Method::DELETE,
            PROMPT_ONE,
            &format!("/api/prompts/{preset_id}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = s
        .json(
            Method::POST,
            "/api/jobs/{job_id}/cancel",
            &format!("/api/jobs/{blocker}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(job["status"], "failed", "{job}");
    assert_eq!(job["error"]["code"], "prompt_not_found", "{job}");
    assert_eq!(job["retryable"], false, "{job}");
    let id = job["job_id"].as_str().unwrap();
    let (st, _) = s
        .json(
            Method::POST,
            "/api/jobs/{job_id}/retry",
            &format!("/api/jobs/{id}/retry"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    server.stop().await;
}

/// 纯色的 PNG（mock 按图像左上角的颜色选择回复的场景）。
fn solid_png(rgb: [u8; 3]) -> Vec<u8> {
    use image::ImageEncoder;
    let img = image::RgbaImage::from_pixel(64, 48, image::Rgba([rgb[0], rgb[1], rgb[2], 255]));
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(img.as_raw(), 64, 48, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

/// 传输重试与修复轮来自真实的适配器与 HTTP mock：第一次 429（`Retry-After`），传输重试得到不是 JSON 的回复，
/// 修复的一轮（带 assistant 消息）得到可用的回复。记录按发出的顺序列出三次尝试，把占位换回图像数据就是 mock
/// 收到的字节，提议与记录对应。
#[tokio::test]
async fn retries_and_repairs_are_recorded_from_the_wire() {
    let mut server = server().await;
    let s = &server;
    let llm = MockLlm::start().unwrap();
    let region = MockRegion::start().unwrap();
    setup(s, &llm, &region).await;
    llm_provider(s, &llm, "mock/429-once").await;
    write(
        &s.import_root.join("m4b-wire/fix.png"),
        &solid_png(LlmScenario::FixOnRepair.color()),
    );
    let import = s.import_dir(&s.import_root.join("m4b-wire")).await;
    assert_eq!(import["result"]["added"], 1, "{import}");
    let assets = s.assets(json!({})).await;
    let asset = assets[0]["asset_id"].as_str().unwrap().to_string();

    let job = run(s, &[&asset], json!([description(None)])).await;
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["progress"]["done"], 1, "{job}");
    let job_id = job["job_id"].as_str().unwrap();
    let (_, v) = item_calls(s, job_id, &asset).await;
    let summary = &v["items"][0]["call"];
    assert_eq!(summary["outcome"], "ok", "{v}");
    assert_eq!(summary["attempt_count"], 3, "{v}");
    assert_eq!(summary["proposal_ids"].as_array().unwrap().len(), 1);
    let (_, record) = s
        .get(
            CALL_ONE,
            &format!("/api/calls/{}", summary["call_id"].as_str().unwrap()),
        )
        .await;
    let attempts = record["attempts"].as_array().unwrap();
    let field = |f: &dyn Fn(&Value) -> Value| attempts.iter().map(f).collect::<Vec<_>>();
    assert_eq!(
        field(&|a| a["kind"].clone()),
        [json!("initial"), json!("retry"), json!("repair")]
    );
    assert_eq!(
        field(&|a| a["response"]["status"].clone()),
        [json!(429), json!(200), json!(200)]
    );
    assert_eq!(
        field(&|a| a["extracted"]["verdict"].clone()),
        [Value::Null, json!("not_json"), json!("ok")]
    );
    assert_eq!(record["images"].as_array().unwrap().len(), 1);
    // 修复的一轮带上一轮的回复（assistant）与追问
    let repair: Value =
        serde_json::from_str(attempts[2]["request"]["body"].as_str().unwrap()).unwrap();
    let roles: Vec<&str> = repair["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["system", "user", "assistant", "user"]);
    assert_eq!(
        repair["messages"][2]["content"],
        attempts[1]["extracted"]["content"]
    );
    // 每次尝试的请求体把占位换回图像数据，就是 mock 收到的字节
    let calls = llm.stats().calls_to("/openai/v1/chat/completions");
    assert_eq!(calls.len(), 3);
    for (attempt, call) in attempts.iter().zip(&calls) {
        let sent: Value = serde_json::from_slice(&call.body).unwrap();
        let data = &sent["messages"][1]["content"][0]["image_url"]["url"];
        assert!(
            data.as_str()
                .unwrap()
                .starts_with("data:image/jpeg;base64,")
        );
        let restored = attempt["request"]["body"]
            .as_str()
            .unwrap()
            .replace(r#"{"$image":0}"#, &data.to_string());
        assert_eq!(restored.as_bytes(), call.body.as_slice());
    }
    assert!(
        llm.stats().shape_errors().is_empty(),
        "{:?}",
        llm.stats().shape_errors()
    );
    server.stop().await;
}

/// 较早创建的任务重试之后覆盖了较新的任务的记录：按写入的顺序，较新的任务的视图显示 superseded（与任务的
/// 创建时间无关），较早的任务的视图显示 current。
#[tokio::test]
async fn older_jobs_retried_supersede_newer_ones() {
    let mut server = server().await;
    let s = &server;
    let llm = MockLlm::start().unwrap();
    let region = MockRegion::start().unwrap();
    setup(s, &llm, &region).await;
    let (asset, _) = seed_rotated(s).await;
    // 较早的任务：凭据无效，立即熔断（任务失败、这一项保持 pending，记录照常写入）
    llm_provider(s, &llm, "mock/auth").await;
    let older = run(s, &[&asset], json!([description(None)])).await;
    assert_eq!(older["status"], "failed", "{older}");
    assert_eq!(older["retryable"], true, "{older}");
    let older_id = older["job_id"].as_str().unwrap().to_string();
    let (_, v) = item_calls(s, &older_id, &asset).await;
    assert_eq!(v["items"][0]["state"], "current", "{v}");

    llm_provider(s, &llm, "mock/default").await;
    let newer = run(s, &[&asset], json!([description(None)])).await;
    assert_eq!(newer["status"], "done", "{newer}");
    let newer_id = newer["job_id"].as_str().unwrap().to_string();
    let (_, v) = item_calls(s, &older_id, &asset).await;
    assert_eq!(
        v["items"][0],
        json!({"step": "description", "state": "superseded", "call": null, "superseded_by": newer_id})
    );

    let (st, v) = s
        .json(
            Method::POST,
            "/api/jobs/{job_id}/retry",
            &format!("/api/jobs/{older_id}/retry"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let retried = s.wait_job(&older_id).await;
    assert_eq!(retried["status"], "done", "{retried}");
    let (_, v) = item_calls(s, &newer_id, &asset).await;
    assert_eq!(
        v["items"][0],
        json!({"step": "description", "state": "superseded", "call": null, "superseded_by": older_id})
    );
    let (_, v) = item_calls(s, &older_id, &asset).await;
    assert_eq!(v["items"][0]["state"], "current", "{v}");
    assert_eq!(v["items"][0]["call"]["job_id"], older_id.as_str());
    assert_eq!(v["items"][0]["call"]["outcome"], "ok");
    server.stop().await;
}
