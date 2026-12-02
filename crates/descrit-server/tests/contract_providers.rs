//! 契约测试：LLM 与区域提供方、凭据、设置的 NL 门槛、标注提供方列表与词条的 localizable。每个接口的契约声明的
//! 状态码都被请求到（401 由 contract.rs 覆盖），响应体按契约 schema 校验。列出模型与测试经真实的 HTTP 客户端
//! （descrit-llm）访问本机的 mock 服务器，不访问任何真实服务；凭据的明文不出现在任何响应中。

mod common;

use std::time::Duration;

use common::*;
use descrit_llm::mock::{MockLlm, MockLlmOptions, MockRegion, MockRegionOptions, RegionBehavior};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

const CREDENTIALS: &str = "/api/credentials";
const CREDENTIAL: &str = "/api/credentials/{name}";
const LLM: &str = "/api/llm/providers";
const LLM_ONE: &str = "/api/llm/providers/{name}";
const LLM_MODELS: &str = "/api/llm/providers/models";
const LLM_TEST: &str = "/api/llm/providers/test";
const REGION: &str = "/api/region/providers";
const REGION_ONE: &str = "/api/region/providers/{name}";
const REGION_TEST: &str = "/api/region/providers/test";
const SETTINGS: &str = "/api/settings";
const ANNOTATORS: &str = "/api/annotators";

const SECRET: &str = "sk-contract-PLAINTEXT-51d0";

/// 出站请求不经代理（CI 的环境变量中可能有代理设置；mock 在本机）。
async fn server() -> TestServer {
    TestServer::start_with(Options {
        fetch: descrit_runtime::FetchSettings {
            proxy: descrit_net::ProxySetting::Disabled,
            ..Default::default()
        },
        ..Options::default()
    })
    .await
}

async fn put(s: &TestServer, template: &str, path: &str, body: Value) -> (StatusCode, Value) {
    s.json(Method::PUT, template, path, Some(body)).await
}

async fn delete(s: &TestServer, template: &str, path: &str) -> (StatusCode, Value) {
    s.json(Method::DELETE, template, path, None).await
}

fn assert_no_secret(v: &Value) {
    assert!(!v.to_string().contains(SECRET), "{v}");
}

async fn put_secret(s: &TestServer, name: &str, secret: &str) -> (StatusCode, Value) {
    let (st, v) = put(
        s,
        CREDENTIAL,
        &format!("{CREDENTIALS}/{name}"),
        json!({ "secret": secret }),
    )
    .await;
    assert_no_secret(&v);
    (st, v)
}

#[tokio::test]
async fn credentials() {
    let mut s = server().await;
    let (st, v) = s.get(CREDENTIALS, CREDENTIALS).await;
    assert_eq!(
        (st, v["items"].as_array().unwrap().len()),
        (StatusCode::OK, 0)
    );

    let (st, v) = put_secret(&s, "openai", &format!("  {SECRET} ")).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["name"], "openai");
    let (st, _) = put_secret(&s, "openai", SECRET).await;
    assert_eq!(st, StatusCode::OK);
    for (name, body) in [
        ("Bad", json!({"secret": "x"})),
        ("ok", json!({"secret": "   "})),
        ("ok", json!({"secret": format!("{SECRET}\u{1}")})),
        ("ok", json!({"secret": "x".repeat(4097)})),
        ("ok", json!({"secret": 1})),
        ("ok", json!({"secret": SECRET, "extra": SECRET})),
        ("ok", json!({})),
    ] {
        let (st, v) = put(&s, CREDENTIAL, &format!("{CREDENTIALS}/{name}"), body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{name} {v}");
        assert_eq!(v["error"]["code"], "invalid_request");
        assert_no_secret(&v);
    }

    // 被提供方引用时不能删除
    let mock = MockLlm::start().unwrap();
    let (st, v) = put(
        &s,
        LLM_ONE,
        "/api/llm/providers/p",
        json!({"protocol": "openai", "base_url": mock.openai_base_url(), "credential": "openai"}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let (st, v) = delete(&s, CREDENTIAL, "/api/credentials/openai").await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(
        v["error"]["details"]["used_by"],
        json!([{"type": "llm", "name": "p"}])
    );
    let (_, v) = s.get(CREDENTIALS, CREDENTIALS).await;
    assert_eq!(
        v["items"][0]["used_by"],
        json!([{"type": "llm", "name": "p"}])
    );
    assert_no_secret(&v);

    for name in ["missing", "Bad%20Name"] {
        let (st, _) = delete(&s, CREDENTIAL, &format!("{CREDENTIALS}/{name}")).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{name}");
    }
    let (st, _) = delete(&s, LLM_ONE, "/api/llm/providers/p").await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, v) = delete(&s, CREDENTIAL, "/api/credentials/openai").await;
    assert_eq!(st, StatusCode::NO_CONTENT, "{v}");
    s.stop().await;
}

/// 凭据保存在数据目录的加密文件中：重启后仍在，文件中没有明文；密钥文件丢失时拒绝启动。
#[tokio::test]
async fn credentials_survive_restart_encrypted() {
    let mut s = server().await;
    let (st, _) = put_secret(&s, "k", SECRET).await;
    assert_eq!(st, StatusCode::CREATED);
    let data = s.data_dir.clone();
    s.restart_with(|_| {}).await;
    let (_, v) = s.get(CREDENTIALS, CREDENTIALS).await;
    assert_eq!(v["items"][0]["name"], "k");
    let raw = std::fs::read(data.join("secrets.bin")).unwrap();
    assert!(!raw.windows(SECRET.len()).any(|w| w == SECRET.as_bytes()));
    assert!(data.join("secret.key").exists());
    s.stop().await;

    let key = data.join("secret.key");
    std::fs::rename(&key, data.join("secret.key.bak")).unwrap();
    let opened = descrit_runtime::Runtime::open(&data, &[]);
    assert!(
        matches!(opened, Err(descrit_runtime::RuntimeError::Secrets(_))),
        "没有密钥时不生成新的密钥、拒绝启动"
    );
    assert!(!key.exists());
}

#[tokio::test]
async fn llm_providers_models_and_tests() {
    let mut s = server().await;
    let mock = MockLlm::start_with(MockLlmOptions {
        api_key: Some(SECRET.into()),
        ..MockLlmOptions::default()
    })
    .unwrap();
    let (st, _) = put_secret(&s, "mock", SECRET).await;
    assert_eq!(st, StatusCode::CREATED);
    let endpoint = |base: &str| json!({"protocol": "openai", "base_url": base, "credential": "mock", "timeout_seconds": 30});

    // 列出模型：凭据在服务端注入
    let (st, v) = s
        .post(LLM_MODELS, LLM_MODELS, endpoint(&mock.openai_base_url()))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    let ids: Vec<&str> = v["models"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["id"].as_str().unwrap())
        .collect();
    assert!(ids.contains(&"mock/default"), "{v}");
    for (base, kind) in [
        (mock.status_base_url(404), "not_supported"),
        (mock.status_base_url(405), "not_supported"),
        (mock.status_base_url(401), "auth"),
        (mock.status_base_url(500), "server_error"),
        (mock.status_base_url(422), "bad_response"),
    ] {
        let (st, v) = s.post(LLM_MODELS, LLM_MODELS, endpoint(&base)).await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(
            (v["ok"].clone(), v["error"]["kind"].clone()),
            (json!(false), json!(kind)),
            "{base} {v}"
        );
        assert_no_secret(&v);
    }
    let mut missing = endpoint(&mock.openai_base_url());
    missing["credential"] = json!("nope");
    let (_, v) = s.post(LLM_MODELS, LLM_MODELS, missing).await;
    assert_eq!(v["error"]["kind"], "credential_missing", "{v}");
    for (body, path) in [
        (endpoint("ftp://127.0.0.1/v1"), "base_url"),
        (endpoint("http://169.254.169.254/v1"), "base_url"),
        (endpoint("http://u:p@127.0.0.1/v1"), "base_url"),
        (
            json!({"protocol": "openai", "base_url": mock.openai_base_url(), "timeout_seconds": 5}),
            "timeout_seconds",
        ),
    ] {
        let (st, v) = s.post(LLM_MODELS, LLM_MODELS, body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{v}");
        assert_eq!(v["error"]["details"]["path"], path, "{v}");
    }

    // 测试一个模型
    let test =
        |model: Value| json!({"endpoint": endpoint(&mock.openai_base_url()), "model": model});
    let (st, v) = s
        .post(LLM_TEST, LLM_TEST, test(json!({"model": "mock/default"})))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        (v["ok"].clone(), v["vision"].clone(), v["json"].clone()),
        (json!(true), json!(true), json!(true)),
        "{v}"
    );
    assert!(
        mock.stats().shape_errors().is_empty(),
        "{:?}",
        mock.stats().shape_errors()
    );
    // 不支持结构化输出：不带 JSON 模式重发一次
    let (_, v) = s
        .post(
            LLM_TEST,
            LLM_TEST,
            test(json!({"model": "mock/no-json-mode"})),
        )
        .await;
    assert_eq!(
        (
            v["vision"].clone(),
            v["json"].clone(),
            v["error"]["kind"].clone()
        ),
        (json!(true), json!(false), json!("json_unsupported")),
        "{v}"
    );
    for (model, kind) in [
        ("mock/auth", "auth"),
        ("mock/refuse", "refused"),
        ("mock/500", "server_error"),
    ] {
        let (_, v) = s
            .post(
                LLM_TEST,
                LLM_TEST,
                test(json!({"model": model, "json_mode": "json_object"})),
            )
            .await;
        assert_eq!(v["error"]["kind"], kind, "{model} {v}");
        assert_no_secret(&v);
    }
    let mut anthropic = test(json!({"model": "m", "json_mode": "json_object"}));
    anthropic["endpoint"]["protocol"] = json!("anthropic");
    let (st, v) = s.post(LLM_TEST, LLM_TEST, anthropic).await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["details"]["path"], "model.json_mode");
    let (st, v) = s
        .post(
            LLM_TEST,
            LLM_TEST,
            test(json!({"model": "m", "max_output_tokens": 10})),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["details"]["path"], "model.max_output_tokens");

    // 保存：key 推导、整体替换、自动填充主来源的引用
    let body = json!({
        "protocol": "openai",
        "base_url": format!("{}/", mock.openai_base_url()),
        "credential": "mock",
        "models": [
            {"model": "mock/default"},
            {"model": "Qwen/Qwen2.5-VL-7B-Instruct", "json_mode": "none", "revision": "r1"}
        ]
    });
    let (st, v) = put(&s, LLM_ONE, "/api/llm/providers/local", body.clone()).await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["base_url"], mock.openai_base_url());
    assert_eq!(v["models"][0]["key"], "mock-default");
    assert_eq!(v["models"][0]["provider"], "llm:local/mock-default");
    assert_eq!(v["models"][1]["key"], "qwen-qwen2.5-vl-7b-instruct");
    let created_at = v["created_at"].clone();
    let mut replaced = body.clone();
    replaced["models"] =
        json!([{"key": "mock-default", "model": "mock/default", "max_output_tokens": 1024}]);
    let (st, v) = put(&s, LLM_ONE, "/api/llm/providers/local", replaced).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["created_at"], created_at);
    assert_eq!(v["models"].as_array().unwrap().len(), 1);
    for (name, body, path) in [
        ("models", body.clone(), "name"),
        ("test", body.clone(), "name"),
        ("Bad", body.clone(), "name"),
        (
            "x",
            json!({"protocol": "openai", "base_url": mock.openai_base_url(), "credential": "nope"}),
            "credential",
        ),
        (
            "x",
            json!({"protocol": "openai", "base_url": mock.openai_base_url(), "concurrency": 0}),
            "concurrency",
        ),
        (
            "x",
            json!({"protocol": "openai", "base_url": mock.openai_base_url(), "models": [{"key": "a", "model": "a"}, {"key": "a", "model": "b"}]}),
            "models[1].key",
        ),
        (
            "x",
            json!({"protocol": "anthropic", "base_url": mock.anthropic_base_url(), "models": [{"model": "a", "json_mode": "json_object"}]}),
            "models[0].json_mode",
        ),
    ] {
        let (st, v) = put(&s, LLM_ONE, &format!("{LLM}/{name}"), body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{name} {v}");
        assert_eq!(v["error"]["details"]["path"], path, "{name} {v}");
    }

    let (st, v) = s
        .json(
            Method::PATCH,
            SETTINGS,
            SETTINGS,
            Some(json!({"autofill": {"nl": "llm:local/mock-default"}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = s.get(LLM, LLM).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["items"][0]["models"][0]["used_by"], json!(["nl"]));
    assert_no_secret(&v);
    let mut without = body.clone();
    without["models"] = json!([{"model": "other"}]);
    let (st, v) = put(&s, LLM_ONE, "/api/llm/providers/local", without).await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["details"]["used_by"], json!(["nl"]));
    let (st, v) = delete(&s, LLM_ONE, "/api/llm/providers/local").await;
    assert_eq!(st, StatusCode::CONFLICT, "{v}");
    assert_eq!(v["error"]["details"]["used_by"], json!(["nl"]));

    let (st, v) = s.get(ANNOTATORS, ANNOTATORS).await;
    assert_eq!(st, StatusCode::OK);
    let local = v["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|a| a["provider"] == "llm:local/mock-default")
        .unwrap_or_else(|| panic!("{v}"));
    assert_eq!(
        (
            local["kinds"].clone(),
            local["available"].clone(),
            local["model"].clone()
        ),
        (json!(["nl"]), json!(true), json!("mock/default"))
    );

    s.json(
        Method::PATCH,
        SETTINGS,
        SETTINGS,
        Some(json!({"autofill": {"nl": null}})),
    )
    .await;
    let (st, _) = delete(&s, LLM_ONE, "/api/llm/providers/local").await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    for name in ["local", "test", "models", "Bad"] {
        let (st, _) = delete(&s, LLM_ONE, &format!("{LLM}/{name}")).await;
        assert_eq!(st, StatusCode::NOT_FOUND, "{name}");
    }
    s.stop().await;
}

#[tokio::test]
async fn region_providers() {
    let mut s = server().await;
    let mock = MockRegion::start_with(MockRegionOptions {
        api_key: Some(SECRET.into()),
        ..MockRegionOptions::default()
    })
    .unwrap();
    put_secret(&s, "r", SECRET).await;
    let input = |base: String| json!({"base_url": base, "credential": "r", "timeout_seconds": 30});

    let (st, v) = s
        .post(REGION_TEST, REGION_TEST, input(mock.base_url()))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["ok"], true, "{v}");
    assert_eq!(v["info"]["protocol"], "descrit.region.v1");
    assert!(
        mock.stats().shape_errors().is_empty(),
        "{:?}",
        mock.stats().shape_errors()
    );
    for (behavior, kind) in [
        (RegionBehavior::OldProtocol, "protocol_unsupported"),
        (RegionBehavior::Unauthorized, "auth"),
        (RegionBehavior::Garbage, "bad_response"),
        (RegionBehavior::ServerError, "server_error"),
    ] {
        let (st, v) = s
            .post(REGION_TEST, REGION_TEST, input(mock.url(behavior)))
            .await;
        assert_eq!(st, StatusCode::OK, "{v}");
        assert_eq!(v["error"]["kind"], kind, "{behavior:?} {v}");
        assert_no_secret(&v);
    }
    let (_, v) = s
        .post(
            REGION_TEST,
            REGION_TEST,
            input(format!("{}/unknown-prefix", mock.base_url())),
        )
        .await;
    assert_eq!(v["error"]["kind"], "not_found", "{v}");
    let (st, v) = s
        .post(
            REGION_TEST,
            REGION_TEST,
            json!({"base_url": mock.base_url(), "max_image_edge": 100}),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    assert_eq!(v["error"]["details"]["path"], "max_image_edge");

    let (st, v) = put(
        &s,
        REGION_ONE,
        "/api/region/providers/la",
        input(mock.base_url()),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    assert_eq!(v["provider"], "region:la");
    assert_eq!(v["max_image_edge"], 1280);
    let (st, _) = put(
        &s,
        REGION_ONE,
        "/api/region/providers/la",
        input(mock.base_url()),
    )
    .await;
    assert_eq!(st, StatusCode::OK);
    for (name, body, path) in [
        ("test", input(mock.base_url()), "name"),
        (
            "x",
            json!({"base_url": mock.base_url(), "credential": "nope"}),
            "credential",
        ),
        (
            "x",
            json!({"base_url": "http://169.254.169.254/"}),
            "base_url",
        ),
        (
            "x",
            json!({"base_url": mock.base_url(), "concurrency": 17}),
            "concurrency",
        ),
    ] {
        let (st, v) = put(&s, REGION_ONE, &format!("{REGION}/{name}"), body).await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{name} {v}");
        assert_eq!(v["error"]["details"]["path"], path, "{name} {v}");
    }
    let (st, v) = s
        .json(
            Method::PATCH,
            SETTINGS,
            SETTINGS,
            Some(json!({"autofill": {"items": "region:la"}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let (st, v) = s.get(REGION, REGION).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["items"][0]["used_by"], json!(["items"]));
    let (st, v) = delete(&s, REGION_ONE, "/api/region/providers/la").await;
    assert_eq!(st, StatusCode::CONFLICT);
    assert_eq!(v["error"]["details"]["used_by"], json!(["items"]));
    s.json(
        Method::PATCH,
        SETTINGS,
        SETTINGS,
        Some(json!({"autofill": {"items": null}})),
    )
    .await;
    let (st, _) = delete(&s, REGION_ONE, "/api/region/providers/la").await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let (st, _) = delete(&s, REGION_ONE, "/api/region/providers/la").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    s.stop().await;
}

#[tokio::test]
async fn nl_gate_settings() {
    let mut s = server().await;
    let (st, v) = s.get(SETTINGS, SETTINGS).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["nl_gate"]["min_chars"], 40);
    let (st, v) = s
        .json(
            Method::PATCH,
            SETTINGS,
            SETTINGS,
            Some(json!({"nl_gate": {"min_chars": 10, "min_reference_coverage": 0.25}})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(
        (
            v["nl_gate"]["min_chars"].clone(),
            v["nl_gate"]["max_chars"].clone()
        ),
        (json!(10), json!(4000))
    );
    for (body, path) in [
        (
            json!({"nl_gate": {"max_chars": 5}}),
            Some("nl_gate.max_chars"),
        ),
        (
            json!({"nl_gate": {"min_chars": -1}}),
            Some("nl_gate.min_chars"),
        ),
        (
            json!({"nl_gate": {"max_unaligned_ratio": 2}}),
            Some("nl_gate.max_unaligned_ratio"),
        ),
        (json!({"nl_gate": {}}), Some("nl_gate")),
        (
            json!({"autofill": {"nl": "builtin:wd14"}}),
            Some("autofill.nl"),
        ),
        (
            json!({"autofill": {"items": "region:missing"}}),
            Some("autofill.items"),
        ),
        (json!({}), None),
    ] {
        let (st, v) = s
            .json(Method::PATCH, SETTINGS, SETTINGS, Some(body.clone()))
            .await;
        assert_eq!(st, StatusCode::BAD_REQUEST, "{body} {v}");
        if let Some(path) = path {
            assert_eq!(v["error"]["details"]["path"], path, "{body} {v}");
        }
    }
    let (_, v) = s.get(SETTINGS, SETTINGS).await;
    assert_eq!(v["nl_gate"]["min_chars"], 10, "失败的修改不保存");
    s.stop().await;
}

#[tokio::test]
async fn provider_events() {
    let mut s = server().await;
    let cookie = s.login().await;
    let mut ev = s.events(Some(&cookie)).await.unwrap();
    put_secret(&s, "k", SECRET).await;
    let seen = ev
        .collect_until(|e| e.iter().any(|e| e["type"] == "credentials.changed"))
        .await;
    assert!(seen.iter().all(|e| !e.to_string().contains(SECRET)));
    let (st, _) = put(
        &s,
        REGION_ONE,
        "/api/region/providers/r",
        json!({"base_url": "http://127.0.0.1:9", "credential": "k"}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    ev.collect_until(|e| {
        e.iter().any(|e| e["type"] == "region_providers.changed")
            && e.iter().any(|e| e["type"] == "credentials.changed")
    })
    .await;
    let (st, _) = put(
        &s,
        LLM_ONE,
        "/api/llm/providers/l",
        json!({"protocol": "openai", "base_url": "http://127.0.0.1:9/v1", "models": [{"model": "m"}]}),
    )
    .await;
    assert_eq!(st, StatusCode::CREATED);
    ev.collect_until(|e| e.iter().any(|e| e["type"] == "llm_providers.changed"))
        .await;
    s.json(
        Method::PATCH,
        SETTINGS,
        SETTINGS,
        Some(json!({"autofill": {"nl": "llm:l/m"}})),
    )
    .await;
    let seen = ev
        .collect_until(|e| {
            e.iter().any(|e| e["type"] == "settings.changed")
                && e.iter().any(|e| e["type"] == "llm_providers.changed")
        })
        .await;
    assert!(seen.iter().all(|e| e["type"] != "region_providers.changed"));
    ev.assert_quiet(Duration::from_millis(300)).await;
    drop(ev);
    s.stop().await;
}

#[tokio::test]
async fn terms_localizable() {
    let mut s = server().await;
    let (st, t) = s
        .post(
            "/api/terms",
            "/api/terms",
            json!({"name": "saber", "category": "character"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{t}");
    assert_eq!(
        (t["localizable"].clone(), t["localizable_manual"].clone()),
        (json!(true), json!(false))
    );
    let id = t["term_id"].as_u64().unwrap();
    let path = format!("/api/terms/{id}");
    let (st, t) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &path,
            Some(json!({"localizable": false})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(
        (t["localizable"].clone(), t["localizable_manual"].clone()),
        (json!(false), json!(true))
    );
    let (st, v) = s.get("/api/terms", "/api/terms?localizable=false").await;
    assert_eq!(st, StatusCode::OK);
    assert!(
        v["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["term_id"] == id),
        "{v}"
    );
    let (_, v) = s.get("/api/terms", "/api/terms?localizable=true").await;
    assert!(
        !v["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|i| i["term_id"] == id),
        "{v}"
    );
    let (st, _) = s.get("/api/terms", "/api/terms?localizable=maybe").await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let (st, t) = s
        .json(
            Method::PATCH,
            "/api/terms/{term_id}",
            &path,
            Some(json!({"localizable": null})),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{t}");
    assert_eq!(
        (t["localizable"].clone(), t["localizable_manual"].clone()),
        (json!(true), json!(false))
    );
    s.stop().await;
}
