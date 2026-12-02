//! LLM 客户端对 mock 的往返：两种协议的请求形态、回复的解析、错误的分类、传输重试与 Retry-After、
//! 取消、并发上限、列出模型与调用记录。

mod common;

use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use common::*;
use descrit_app::{
    CallLog, ChatMessage, Finish, Limiter, ModelListing, Part, RemoteError, Role, UnavailableKind,
};
use descrit_domain::{CallAttemptKind, JsonMode, LlmProtocol, LlmReplyVerdict, sha256_of};
use descrit_llm::mock::{LlmBehavior, LlmScenario, MOCK_REASONING, MockLlm, MockLlmOptions};
use descrit_llm::{ANTHROPIC_VERSION, RemoteClients};
use serde_json::{Value, json};

const OPENAI_CHAT: &str = "/openai/v1/chat/completions";
const ANTHROPIC_MESSAGES: &str = "/anthropic/v1/messages";

fn mock_with_key(key: &str) -> MockLlm {
    MockLlm::start_with(MockLlmOptions {
        api_key: Some(key.into()),
        ..MockLlmOptions::default()
    })
    .unwrap()
}

fn endpoint(
    mock: &MockLlm,
    protocol: LlmProtocol,
    secret: Option<&str>,
) -> descrit_app::LlmEndpoint {
    let base = match protocol {
        LlmProtocol::OpenAi => mock.openai_base_url(),
        LlmProtocol::Anthropic => mock.anthropic_base_url(),
    };
    llm_endpoint(protocol, base, secret)
}

fn default_reply_json() -> Value {
    json!({
        "nl": "The picture shows red umbrella and wooden table in a calm, evenly lit scene.",
        "links": [
            {"text": "red umbrella", "terms": ["red_umbrella"], "region": "R1"},
            {"text": "wooden table", "terms": ["wooden_table"], "region": null}
        ],
        "disagreements": []
    })
}

#[test]
fn openai_round_trip() {
    let mock = mock_with_key("sk-test-openai");
    let (c, sleeper) = clients();
    let ep = endpoint(&mock, LlmProtocol::OpenAi, Some("sk-test-openai"));
    let req = chat_request(
        "mock/default",
        JsonMode::JsonSchema,
        Some(LlmScenario::Default.image(64, 48)),
    );
    let reply = c
        .llm
        .chat(&ep, &req, &mut CallLog::new(), &cancel())
        .unwrap();
    assert_eq!(reply.finish, Finish::Stop);
    assert_eq!(reply.attempts, 1);
    assert_eq!(
        serde_json::from_str::<Value>(&reply.content).unwrap(),
        default_reply_json()
    );
    let usage = reply.usage.unwrap();
    assert!(usage.input_tokens.unwrap() > 0 && usage.output_tokens.unwrap() > 0);
    assert_eq!(reply.sent_images.len(), 1);
    assert_eq!(
        (reply.sent_images[0].width, reply.sent_images[0].height),
        (64, 48)
    );
    assert!(reply.sent_images[0].bytes > 0);
    assert!(sleeper.waits().is_empty());

    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
    let calls = mock.stats().calls_to(OPENAI_CHAT);
    assert_eq!(calls.len(), 1);
    let call = &calls[0];
    assert_eq!(call.header("authorization"), Some("Bearer sk-test-openai"));
    assert_eq!(call.header("x-api-key"), None);
    assert_eq!(call.header("content-type"), Some("application/json"));
    assert_eq!(call.status, Some(200));
    let body = call.json().unwrap();
    assert_eq!(body["model"], "mock/default");
    assert_eq!(body["max_tokens"], 1024);
    assert_eq!(body["stream"], false);
    for k in ["temperature", "top_p", "seed", "max_completion_tokens"] {
        assert!(body.get(k).is_none(), "{k}");
    }
    assert_eq!(
        body["response_format"],
        json!({"type": "json_schema", "json_schema": {
            "name": "descrit_nl", "strict": true, "schema": schema().schema
        }})
    );
    assert_eq!(
        body["messages"][0],
        json!({"role": "system", "content": "You are a careful image annotator."})
    );
    let parts = body["messages"][1]["content"].as_array().unwrap();
    assert_eq!(parts[0]["type"], "image_url");
    assert_eq!(
        parts[0]["image_url"].as_object().unwrap().len(),
        1,
        "no detail"
    );
    assert!(
        parts[0]["image_url"]["url"]
            .as_str()
            .unwrap()
            .starts_with("data:image/jpeg;base64,")
    );
    assert_eq!(parts[1]["type"], "text");
}

#[test]
fn anthropic_round_trip() {
    let mock = mock_with_key("sk-ant-test");
    let (c, _) = clients();
    let ep = endpoint(&mock, LlmProtocol::Anthropic, Some("sk-ant-test"));
    let req = chat_request(
        "mock/default",
        JsonMode::JsonSchema,
        Some(LlmScenario::Default.image(40, 80)),
    );
    let reply = c
        .llm
        .chat(&ep, &req, &mut CallLog::new(), &cancel())
        .unwrap();
    // 两个 text 块拼接，thinking 块忽略
    assert_eq!(
        serde_json::from_str::<Value>(&reply.content).unwrap(),
        default_reply_json()
    );
    assert_eq!(reply.finish, Finish::Stop);
    assert!(reply.usage.unwrap().output_tokens.unwrap() > 0);
    assert_eq!(
        (reply.sent_images[0].width, reply.sent_images[0].height),
        (40, 80)
    );

    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
    let call = &mock.stats().calls_to(ANTHROPIC_MESSAGES)[0];
    assert_eq!(call.header("x-api-key"), Some("sk-ant-test"));
    assert_eq!(call.header("anthropic-version"), Some(ANTHROPIC_VERSION));
    assert_eq!(call.header("authorization"), None);
    let body = call.json().unwrap();
    assert_eq!(body["system"], "You are a careful image annotator.");
    assert_eq!(body["max_tokens"], 1024);
    for k in [
        "temperature",
        "top_p",
        "top_k",
        "response_format",
        "output_format",
    ] {
        assert!(body.get(k).is_none(), "{k}");
    }
    assert_eq!(
        body["output_config"],
        json!({"format": {"type": "json_schema", "schema": schema().schema}})
    );
    let messages = body["messages"].as_array().unwrap();
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0]["role"], "user");
    let blocks = messages[0]["content"].as_array().unwrap();
    assert_eq!(blocks[0]["type"], "image");
    assert_eq!(blocks[0]["source"]["type"], "base64");
    assert_eq!(blocks[0]["source"]["media_type"], "image/jpeg");
    assert_eq!(blocks[1]["type"], "text");
}

#[test]
fn images_come_before_text_for_anthropic_and_keep_their_order_for_openai() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    let mut req = chat_request("mock/default", JsonMode::None, None);
    req.messages[1].parts = vec![
        Part::Text("first".into()),
        Part::Image {
            image: Arc::new(LlmScenario::Default.image(8, 8)),
            max_edge: 64,
        },
        Part::Text("second".into()),
        Part::Image {
            image: Arc::new(LlmScenario::Default.image(16, 4)),
            max_edge: 8,
        },
    ];
    let ep = endpoint(&mock, LlmProtocol::Anthropic, None);
    let reply = c
        .llm
        .chat(&ep, &req, &mut CallLog::new(), &cancel())
        .unwrap();
    let sizes: Vec<_> = reply
        .sent_images
        .iter()
        .map(|s| (s.width, s.height))
        .collect();
    assert_eq!(sizes, vec![(8, 8), (8, 2)]);
    let body = mock.stats().calls_to(ANTHROPIC_MESSAGES)[0].json().unwrap();
    let types: Vec<&str> = body["messages"][0]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["image", "image", "text", "text"]);
    assert_eq!(body["messages"][0]["content"][2]["text"], "first");
    assert!(body.get("output_config").is_none());

    let ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    c.llm
        .chat(&ep, &req, &mut CallLog::new(), &cancel())
        .unwrap();
    let body = mock.stats().calls_to(OPENAI_CHAT)[0].json().unwrap();
    let types: Vec<&str> = body["messages"][1]["content"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["type"].as_str().unwrap())
        .collect();
    assert_eq!(types, ["text", "image_url", "text", "image_url"]);
    assert!(body.get("response_format").is_none());
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

#[test]
fn json_modes_select_the_right_fields() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    let ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    c.llm
        .chat(
            &ep,
            &chat_request("m", JsonMode::JsonObject, None),
            &mut CallLog::new(),
            &cancel(),
        )
        .unwrap();
    let body = mock.stats().calls_to(OPENAI_CHAT)[0].json().unwrap();
    assert_eq!(body["response_format"], json!({"type": "json_object"}));
    // anthropic 没有 json_object：只靠提示词
    let ep = endpoint(&mock, LlmProtocol::Anthropic, None);
    c.llm
        .chat(
            &ep,
            &chat_request("m", JsonMode::JsonObject, None),
            &mut CallLog::new(),
            &cancel(),
        )
        .unwrap();
    let body = mock.stats().calls_to(ANTHROPIC_MESSAGES)[0].json().unwrap();
    assert!(body.get("output_config").is_none());
    // 没有凭据时不发送鉴权头
    let call = &mock.stats().calls_to(ANTHROPIC_MESSAGES)[0];
    assert_eq!(call.header("x-api-key"), None);
    assert_eq!(
        mock.stats().calls_to(OPENAI_CHAT)[0].header("authorization"),
        None
    );
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

#[test]
fn root_base_urls_work_for_both_protocols() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    let openai = llm_endpoint(LlmProtocol::OpenAi, format!("{}/v1", mock.base_url()), None);
    let anthropic = llm_endpoint(LlmProtocol::Anthropic, mock.base_url(), None);
    for ep in [&openai, &anthropic] {
        c.llm
            .chat(
                ep,
                &chat_request("m", JsonMode::None, None),
                &mut CallLog::new(),
                &cancel(),
            )
            .unwrap();
        let ids: Vec<String> = c
            .llm
            .list_models(ep, &cancel())
            .unwrap()
            .into_iter()
            .map(|m| m.id)
            .collect();
        assert_eq!(ids, MockLlm::model_ids());
    }
    assert_eq!(mock.stats().count("/v1/chat/completions"), 1);
    assert_eq!(mock.stats().count("/v1/messages"), 1);
}

#[test]
fn truncation_and_refusal_are_detected() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    for protocol in LlmProtocol::ALL {
        let ep = endpoint(&mock, protocol, None);
        let chat = |model: &str| {
            c.llm
                .chat(
                    &ep,
                    &chat_request(model, JsonMode::JsonSchema, None),
                    &mut CallLog::new(),
                    &cancel(),
                )
                .unwrap()
        };
        let r = chat(LlmBehavior::Truncate.model());
        assert_eq!(r.finish, Finish::Truncated, "{protocol:?}");
        assert!(serde_json::from_str::<Value>(&r.content).is_err());
        let r = chat(LlmBehavior::Refuse.model());
        assert_eq!(
            (r.finish, r.content.as_str()),
            (Finish::Refused, ""),
            "{protocol:?}"
        );
        let r = chat(LlmBehavior::ContentFilter.model());
        assert_eq!(r.finish, Finish::Refused, "{protocol:?}");
    }
}

#[test]
fn statuses_are_classified() {
    let mock = MockLlm::start().unwrap();
    let (c, sleeper) = clients();
    let chat = |base: String, protocol, model: &str| {
        let ep = llm_endpoint(protocol, base, None);
        c.llm.chat(
            &ep,
            &chat_request(model, JsonMode::JsonSchema, None),
            &mut CallLog::new(),
            &cancel(),
        )
    };
    let status = |s: u16| mock.status_base_url(s);
    assert!(matches!(
        chat(status(401), LlmProtocol::OpenAi, "m"),
        Err(RemoteError::Auth { status: 401, .. })
    ));
    assert!(matches!(
        chat(status(403), LlmProtocol::Anthropic, "m"),
        Err(RemoteError::Auth { status: 403, .. })
    ));
    assert!(matches!(
        chat(status(404), LlmProtocol::OpenAi, "m"),
        Err(RemoteError::NotFound { status: 404, .. })
    ));
    for s in [400, 405, 413, 422] {
        assert!(
            matches!(
                chat(status(s), LlmProtocol::OpenAi, "m"),
                Err(RemoteError::Rejected { status, .. }) if status == s
            ),
            "{s}"
        );
    }
    assert!(matches!(
        chat(status(408), LlmProtocol::OpenAi, "m"),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Timeout,
            status: Some(408),
            ..
        })
    ));
    // 2xx 但不是预期的形状
    assert!(matches!(
        chat(status(200), LlmProtocol::OpenAi, "m"),
        Err(RemoteError::BadResponse(_))
    ));
    assert!(matches!(
        chat(status(200), LlmProtocol::Anthropic, "m"),
        Err(RemoteError::BadResponse(_))
    ));
    match chat(
        mock.openai_base_url(),
        LlmProtocol::OpenAi,
        LlmBehavior::NoJsonMode.model(),
    ) {
        Err(RemoteError::Rejected {
            status: 400,
            message,
        }) => {
            assert!(message.contains("structured output"), "{message}")
        }
        other => panic!("{other:?}"),
    }
    // 不要求结构化输出时正常
    let ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    let r = c.llm.chat(
        &ep,
        &chat_request(LlmBehavior::NoJsonMode.model(), JsonMode::None, None),
        &mut CallLog::new(),
        &cancel(),
    );
    assert!(r.is_ok());
    // retry 为 false：5xx 不重试
    match chat(
        mock.openai_base_url(),
        LlmProtocol::OpenAi,
        LlmBehavior::ServerError.model(),
    ) {
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Server,
            status: Some(500),
            ..
        }) => {}
        other => panic!("{other:?}"),
    }
    assert!(sleeper.waits().is_empty());
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

fn retrying(ep: &mut descrit_app::LlmEndpoint) -> &mut descrit_app::LlmEndpoint {
    ep.retry = true;
    ep
}

#[test]
fn retryable_failures_are_retried_with_backoff() {
    let mock = MockLlm::start().unwrap();
    let (c, sleeper) = clients();
    let mut ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    let req = chat_request(LlmBehavior::ServerError.model(), JsonMode::None, None);
    let r = c
        .llm
        .chat(retrying(&mut ep), &req, &mut CallLog::new(), &cancel());
    assert!(matches!(
        r,
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Server,
            status: Some(500),
            ..
        })
    ));
    assert_eq!(mock.stats().count(OPENAI_CHAT), 3);
    assert_eq!(
        sleeper.waits(),
        [Duration::from_secs(1), Duration::from_secs(4)]
    );

    // 529：anthropic 重试，openai 不重试
    let (c, sleeper) = clients();
    let mut ep = endpoint(&mock, LlmProtocol::Anthropic, None);
    let req = chat_request(LlmBehavior::Overloaded.model(), JsonMode::None, None);
    assert!(matches!(
        c.llm
            .chat(retrying(&mut ep), &req, &mut CallLog::new(), &cancel()),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Server,
            status: Some(529),
            ..
        })
    ));
    assert_eq!(mock.stats().count(ANTHROPIC_MESSAGES), 3);
    assert_eq!(sleeper.waits().len(), 2);
    let (c, sleeper) = clients();
    let mut ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    mock.reset();
    assert!(matches!(
        c.llm
            .chat(retrying(&mut ep), &req, &mut CallLog::new(), &cancel()),
        Err(RemoteError::Unavailable {
            status: Some(529),
            ..
        })
    ));
    assert_eq!(mock.stats().count(OPENAI_CHAT), 1);
    assert!(sleeper.waits().is_empty());

    // 408、502、503、504：两种协议都重试
    for status in [408u16, 502, 503, 504] {
        for protocol in [LlmProtocol::OpenAi, LlmProtocol::Anthropic] {
            let (c, _) = clients();
            mock.reset();
            let mut ep = llm_endpoint(protocol, mock.status_base_url(status), None);
            let r = c.llm.chat(
                retrying(&mut ep),
                &chat_request("m", JsonMode::None, None),
                &mut CallLog::new(),
                &cancel(),
            );
            assert!(
                matches!(r, Err(RemoteError::Unavailable { status: Some(s), .. }) if s == status),
                "{status} {protocol:?} {r:?}"
            );
            assert_eq!(mock.stats().total(), 3, "{status} {protocol:?}");
        }
    }

    // 4xx 不重试
    let (c, sleeper) = clients();
    mock.reset();
    let mut ep = llm_endpoint(LlmProtocol::OpenAi, mock.status_base_url(400), None);
    let _ = c.llm.chat(
        retrying(&mut ep),
        &chat_request("m", JsonMode::None, None),
        &mut CallLog::new(),
        &cancel(),
    );
    assert_eq!(mock.stats().total(), 1);
    assert!(sleeper.waits().is_empty());
}

#[test]
fn retry_after_is_honoured_and_capped() {
    let mock = MockLlm::start().unwrap();
    for protocol in LlmProtocol::ALL {
        mock.reset();
        let (c, sleeper) = clients();
        let mut ep = endpoint(&mock, protocol, None);
        let req = chat_request(LlmBehavior::RateLimitedOnce.model(), JsonMode::None, None);
        let reply = c
            .llm
            .chat(retrying(&mut ep), &req, &mut CallLog::new(), &cancel())
            .unwrap();
        assert_eq!(reply.attempts, 2);
        assert_eq!(sleeper.waits(), [Duration::from_secs(3)]);
        assert_eq!(mock.stats().total(), 2);

        // Retry-After: 120 → 等待上限 30 秒
        let (c, sleeper) = clients();
        let req = chat_request(LlmBehavior::RateLimited.model(), JsonMode::None, None);
        assert!(matches!(
            c.llm.chat(&ep, &req, &mut CallLog::new(), &cancel()),
            Err(RemoteError::Unavailable {
                kind: UnavailableKind::RateLimited,
                status: Some(429),
                ..
            })
        ));
        assert_eq!(
            sleeper.waits(),
            [Duration::from_secs(30), Duration::from_secs(30)]
        );
    }
    // retry 为 false：429 直接返回
    mock.reset();
    let (c, sleeper) = clients();
    let ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    let req = chat_request(LlmBehavior::RateLimitedOnce.model(), JsonMode::None, None);
    assert!(matches!(
        c.llm.chat(&ep, &req, &mut CallLog::new(), &cancel()),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::RateLimited,
            ..
        })
    ));
    assert!(sleeper.waits().is_empty());
}

#[test]
fn transport_failures_are_classified() {
    let (c, sleeper) = clients();
    let closed = {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let mut ep = llm_endpoint(
        LlmProtocol::OpenAi,
        format!("http://127.0.0.1:{closed}/v1"),
        None,
    );
    let req = chat_request("m", JsonMode::None, None);
    assert!(matches!(
        c.llm.chat(&ep, &req, &mut CallLog::new(), &cancel()),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Connect,
            status: None,
            ..
        })
    ));
    assert!(sleeper.waits().is_empty());
    assert!(matches!(
        c.llm
            .chat(retrying(&mut ep), &req, &mut CallLog::new(), &cancel()),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Connect,
            ..
        })
    ));
    assert_eq!(
        sleeper.waits(),
        [Duration::from_secs(1), Duration::from_secs(4)]
    );

    // 链路本地地址被出站防护拦截（不发出连接），不重试
    let (c, sleeper) = clients();
    let mut ep = llm_endpoint(
        LlmProtocol::OpenAi,
        "http://169.254.169.254/v1".into(),
        None,
    );
    assert!(matches!(
        c.llm
            .chat(retrying(&mut ep), &req, &mut CallLog::new(), &cancel()),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Blocked,
            ..
        })
    ));
    assert!(sleeper.waits().is_empty());

    // 超时
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    let mut ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    ep.timeout = Duration::from_millis(200);
    let req = chat_request(LlmBehavior::Slow.model(), JsonMode::None, None);
    assert!(matches!(
        c.llm.chat(&ep, &req, &mut CallLog::new(), &cancel()),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Timeout,
            ..
        })
    ));
}

#[test]
fn local_rejections_send_nothing() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    for protocol in LlmProtocol::ALL {
        let ep = endpoint(&mock, protocol, None);
        let mut req = chat_request("m", JsonMode::None, None);
        req.messages[0].parts.push(Part::Image {
            image: Arc::new(LlmScenario::Default.image(4, 4)),
            max_edge: 64,
        });
        assert!(matches!(
            c.llm.chat(&ep, &req, &mut CallLog::new(), &cancel()),
            Err(RemoteError::Rejected { status: 0, .. })
        ));
        // 凭据中有换行
        let ep = endpoint(&mock, protocol, Some("sk-bad\nkey"));
        assert!(matches!(
            c.llm.chat(
                &ep,
                &chat_request("m", JsonMode::None, None),
                &mut CallLog::new(),
                &cancel()
            ),
            Err(RemoteError::Auth { status: 0, .. })
        ));
    }
    assert_eq!(mock.stats().total(), 0);
}

#[test]
fn cancelling_stops_in_flight_requests_and_backoff() {
    let mock = MockLlm::start().unwrap();
    // 已经取消：不发出请求
    let (c, _) = clients();
    let ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    let flag = cancel();
    flag.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(
        c.llm
            .chat(
                &ep,
                &chat_request("m", JsonMode::None, None),
                &mut CallLog::new(),
                &flag
            )
            .unwrap_err(),
        RemoteError::Cancelled
    );
    assert_eq!(mock.stats().total(), 0);

    // 在途的请求
    for protocol in LlmProtocol::ALL {
        let ep = endpoint(&mock, protocol, None);
        let (flag, setter) = cancel_after(Duration::from_millis(300));
        let r = c.llm.chat(
            &ep,
            &chat_request(LlmBehavior::Hang.model(), JsonMode::None, None),
            &mut CallLog::new(),
            &flag,
        );
        let cancelled_at = setter.join().unwrap();
        assert_eq!(r.unwrap_err(), RemoteError::Cancelled);
        assert!(cancelled_at.elapsed() < Duration::from_secs(1));
    }

    // 退避的等待（真实的等待）
    mock.reset();
    let c = RemoteClients::new(net());
    let mut ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    let (flag, setter) = cancel_after(Duration::from_millis(300));
    let r = c.llm.chat(
        retrying(&mut ep),
        &chat_request(LlmBehavior::ServerError.model(), JsonMode::None, None),
        &mut CallLog::new(),
        &flag,
    );
    let cancelled_at = setter.join().unwrap();
    assert_eq!(r.unwrap_err(), RemoteError::Cancelled);
    assert!(cancelled_at.elapsed() < Duration::from_secs(1));
    assert_eq!(mock.stats().count(OPENAI_CHAT), 1);
}

#[test]
fn queued_requests_respond_to_cancel() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    let mut ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    ep.limiter = Some(Limiter {
        key: "llm:queued".into(),
        permits: 1,
        version: 0,
    });
    let holder_cancel = cancel();
    let holder = {
        let (c, ep, flag) = (c.clone(), ep.clone(), holder_cancel.clone());
        thread::spawn(move || {
            c.llm.chat(
                &ep,
                &chat_request(LlmBehavior::Hang.model(), JsonMode::None, None),
                &mut CallLog::new(),
                &flag,
            )
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while mock.stats().in_flight() < 1 {
        assert!(Instant::now() < deadline);
        thread::sleep(Duration::from_millis(5));
    }
    let (flag, setter) = cancel_after(Duration::from_millis(300));
    let mut log = CallLog::new();
    let r = c.llm.chat(
        &ep,
        &chat_request(
            "m",
            JsonMode::None,
            Some(LlmScenario::Default.image(16, 16)),
        ),
        &mut log,
        &flag,
    );
    let cancelled_at = setter.join().unwrap();
    assert_eq!(r.unwrap_err(), RemoteError::Cancelled);
    assert!(cancelled_at.elapsed() < Duration::from_secs(1));
    // 排队的请求没有到达 mock；调用记录中什么都没有（图像在发出第一次尝试时才登记）
    assert_eq!(mock.stats().total(), 1);
    assert!(log.attempts.is_empty() && log.images.is_empty(), "{log:?}");
    holder_cancel.store(true, std::sync::atomic::Ordering::SeqCst);
    assert_eq!(holder.join().unwrap().unwrap_err(), RemoteError::Cancelled);
    // 许可已归还
    c.llm
        .chat(
            &ep,
            &chat_request("m", JsonMode::None, None),
            &mut CallLog::new(),
            &cancel(),
        )
        .unwrap();
}

#[test]
fn concurrency_is_limited_per_provider() {
    for permits in [1u32, 2] {
        let mock = MockLlm::start().unwrap();
        let (c, _) = clients();
        let mut ep = endpoint(&mock, LlmProtocol::Anthropic, None);
        ep.limiter = Some(Limiter {
            key: "llm:limited".into(),
            permits,
            version: 0,
        });
        let handles: Vec<_> = (0..4)
            .map(|_| {
                let (c, ep) = (c.clone(), ep.clone());
                thread::spawn(move || {
                    c.llm.chat(
                        &ep,
                        &chat_request(LlmBehavior::Slow.model(), JsonMode::None, None),
                        &mut CallLog::new(),
                        &cancel(),
                    )
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap().unwrap();
        }
        assert_eq!(mock.stats().max_in_flight(), permits as usize);
        assert_eq!(mock.stats().total(), 4);
    }
}

#[test]
fn models_are_listed() {
    let mock = mock_with_key("sk-models");
    let (c, _) = clients();
    let ep = endpoint(&mock, LlmProtocol::OpenAi, Some("sk-models"));
    let models = c.llm.list_models(&ep, &cancel()).unwrap();
    let expected: Vec<ModelListing> = MockLlm::model_ids()
        .into_iter()
        .map(|id| ModelListing {
            id,
            owned_by: Some("descrit-mock".into()),
        })
        .collect();
    assert_eq!(models, expected);
    let call = &mock.stats().calls_to("/openai/v1/models")[0];
    assert_eq!(call.header("authorization"), Some("Bearer sk-models"));

    // anthropic：全部页
    let ep = endpoint(&mock, LlmProtocol::Anthropic, Some("sk-models"));
    let models = c.llm.list_models(&ep, &cancel()).unwrap();
    let ids: Vec<String> = models.iter().map(|m| m.id.clone()).collect();
    assert_eq!(ids, MockLlm::model_ids());
    assert!(models.iter().all(|m| m.owned_by.is_none()));
    let calls = mock.stats().calls_to("/anthropic/v1/models");
    assert_eq!(calls.len(), 3);
    assert_eq!(calls[0].query.as_deref(), Some("limit=1000"));
    assert!(
        calls[1]
            .query
            .as_deref()
            .unwrap()
            .starts_with("limit=1000&after_id=mock%2F")
    );
    assert_eq!(calls[0].header("x-api-key"), Some("sk-models"));
    assert_eq!(
        calls[0].header("anthropic-version"),
        Some(ANTHROPIC_VERSION)
    );
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());

    // 端点没有列出模型的接口：404 与 405 都是 NotFound
    for status in [404, 405] {
        let ep = llm_endpoint(
            LlmProtocol::OpenAi,
            format!("{}/v1", mock.status_base_url(status)),
            None,
        );
        assert!(matches!(
            c.llm.list_models(&ep, &cancel()),
            Err(RemoteError::NotFound { status: s, .. }) if s == status
        ));
    }
    // 鉴权失败
    let ep = endpoint(&mock, LlmProtocol::Anthropic, Some("sk-wrong"));
    assert!(matches!(
        c.llm.list_models(&ep, &cancel()),
        Err(RemoteError::Auth { status: 401, .. })
    ));
}

fn reply_for(c: &RemoteClients, mock: &MockLlm, protocol: LlmProtocol, s: LlmScenario) -> String {
    let ep = endpoint(mock, protocol, None);
    c.llm
        .chat(
            &ep,
            &chat_request("mock/default", JsonMode::JsonSchema, Some(s.image(32, 32))),
            &mut CallLog::new(),
            &cancel(),
        )
        .unwrap()
        .content
}

#[test]
fn image_colors_select_scenarios() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    for protocol in LlmProtocol::ALL {
        for s in LlmScenario::ALL {
            let content = reply_for(&c, &mock, protocol, s);
            assert!(!content.is_empty(), "{s:?}");
            let parsed = serde_json::from_str::<Value>(&content);
            match s {
                LlmScenario::Default => assert_eq!(parsed.unwrap(), default_reply_json()),
                LlmScenario::NotJson | LlmScenario::TruncatedJson | LlmScenario::FixOnRepair => {
                    assert!(parsed.is_err(), "{s:?}")
                }
                LlmScenario::Fenced => assert!(content.starts_with("```json"), "{s:?}"),
                LlmScenario::Bom => assert!(content.starts_with('\u{feff}')),
                LlmScenario::NonUtf8 => assert!(content.contains('\u{fffd}'), "{content}"),
                LlmScenario::TooManyLinks => {
                    assert_eq!(parsed.unwrap()["links"].as_array().unwrap().len(), 600)
                }
                LlmScenario::UnknownRegion => {
                    assert_eq!(parsed.unwrap()["links"][0]["region"], "R99")
                }
                _ => {}
            }
        }
    }
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

#[test]
fn fix_on_repair_is_valid_in_the_repair_round() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    for protocol in LlmProtocol::ALL {
        let ep = endpoint(&mock, protocol, None);
        let mut req = chat_request(
            "mock/default",
            JsonMode::None,
            Some(LlmScenario::FixOnRepair.image(16, 16)),
        );
        let first = c
            .llm
            .chat(&ep, &req, &mut CallLog::new(), &cancel())
            .unwrap();
        assert!(serde_json::from_str::<Value>(&first.content).is_err());
        req.messages.push(ChatMessage {
            role: Role::Assistant,
            parts: vec![Part::Text(first.content)],
        });
        req.messages.push(ChatMessage {
            role: Role::User,
            parts: vec![Part::Text(
                "That was not valid JSON. Reply with the JSON object only.".into(),
            )],
        });
        let second = c
            .llm
            .chat(&ep, &req, &mut CallLog::new(), &cancel())
            .unwrap();
        assert_eq!(
            serde_json::from_str::<Value>(&second.content).unwrap(),
            default_reply_json()
        );
    }
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

/// 修复的一轮中回复的文字为空（例如只有推理内容）：Anthropic 不发送内容为空的消息（API 拒绝它）。
#[test]
fn empty_messages_are_not_sent_to_anthropic() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    let ep = endpoint(&mock, LlmProtocol::Anthropic, None);
    let mut req = chat_request("m", JsonMode::None, None);
    req.messages.push(ChatMessage {
        role: Role::Assistant,
        parts: vec![Part::Text("  \n".into())],
    });
    req.messages.push(ChatMessage {
        role: Role::User,
        parts: vec![Part::Text("Reply again with only the JSON object.".into())],
    });
    c.llm
        .chat(&ep, &req, &mut CallLog::new(), &cancel())
        .unwrap();
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
    let body = mock.stats().calls_to(ANTHROPIC_MESSAGES)[0].json().unwrap();
    let roles: Vec<&str> = body["messages"]
        .as_array()
        .unwrap()
        .iter()
        .map(|m| m["role"].as_str().unwrap())
        .collect();
    assert_eq!(roles, ["user", "user"]);
}

/// 调用记录：每次尝试（含传输重试）的请求体与发出的字节逐一对应（图像换成占位）、回复体与提取出的内容；
/// 没有请求头与凭据。
#[test]
fn call_logs_record_every_attempt() {
    const KEY: &str = "sk-call-log-secret";
    let mock = mock_with_key(KEY);
    for protocol in LlmProtocol::ALL {
        mock.reset();
        let (c, _) = clients();
        let ep = endpoint(&mock, protocol, Some(KEY));
        let image = LlmScenario::Default.image(64, 48);
        let req = chat_request(
            LlmBehavior::Reasoning.model(),
            JsonMode::JsonSchema,
            Some(image.clone()),
        );
        let mut log = CallLog::new();
        let reply = c.llm.chat(&ep, &req, &mut log, &cancel()).unwrap();
        assert_eq!(log.attempts.len(), 1, "{protocol:?}");
        let a = &log.attempts[0];
        assert_eq!(a.kind, CallAttemptKind::Initial);
        assert_eq!(a.request.method, "POST");
        let path = match protocol {
            LlmProtocol::OpenAi => OPENAI_CHAT,
            LlmProtocol::Anthropic => ANTHROPIC_MESSAGES,
        };
        assert!(a.request.url.ends_with(path), "{}", a.request.url);
        // 请求体：把占位换回图像数据就是发出的字节
        let sent = mock.stats().calls_to(path)[0].body.clone();
        let sent_json: Value = serde_json::from_slice(&sent).unwrap();
        let data = match protocol {
            LlmProtocol::OpenAi => {
                sent_json["messages"][1]["content"][0]["image_url"]["url"].clone()
            }
            LlmProtocol::Anthropic => {
                sent_json["messages"][0]["content"][0]["source"]["data"].clone()
            }
        };
        assert!(
            !a.request.body.contains("base64,") && !a.request.body.contains(data.as_str().unwrap())
        );
        let restored = a.request.body.replace(r#"{"$image":0}"#, &data.to_string());
        assert_eq!(restored.as_bytes(), sent.as_slice(), "{protocol:?}");
        // 图像的清单：sha256 为发出的 JPEG 字节
        assert_eq!(log.images.len(), 1);
        let jpeg_b64 = data
            .as_str()
            .unwrap()
            .trim_start_matches("data:image/jpeg;base64,");
        use base64::Engine;
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(jpeg_b64)
            .unwrap();
        let img = &log.images[0];
        assert_eq!(
            (
                img.index,
                img.media_type.as_str(),
                img.width,
                img.height,
                img.bytes
            ),
            (0, "image/jpeg", 64, 48, jpeg.len() as u64)
        );
        assert_eq!(img.sha256, sha256_of(&jpeg));
        assert_eq!(img.max_edge, 1568);
        assert_eq!(
            c.llm.encode_image(&image, img.max_edge).unwrap(),
            jpeg,
            "按同样的规则重新编码得到同样的字节"
        );
        // 回复与提取
        assert_eq!(a.response.status, Some(200));
        assert_eq!(a.response.error, None);
        let body = a.response.body.as_deref().unwrap();
        assert_eq!(a.response.body_bytes, body.len() as u64);
        let e = a.extracted.as_ref().unwrap();
        assert_eq!(e.content.as_deref(), Some(reply.content.as_str()));
        let expected_reasoning = match protocol {
            LlmProtocol::OpenAi => MOCK_REASONING[0].to_string(),
            LlmProtocol::Anthropic => MOCK_REASONING.join("\n\n"),
        };
        assert_eq!(e.reasoning.as_deref(), Some(expected_reasoning.as_str()));
        let finish = match protocol {
            LlmProtocol::OpenAi => "stop",
            LlmProtocol::Anthropic => "end_turn",
        };
        assert_eq!(e.finish.as_deref(), Some(finish));
        assert!(e.usage.unwrap().input_tokens > 0);
        assert_eq!(e.verdict, LlmReplyVerdict::Ok);
        // 不含凭据与请求头
        let text = format!("{log:?}");
        assert!(!text.contains(KEY), "{text}");
        assert!(!text.to_ascii_lowercase().contains("authorization"));

        // 内联的 <think> 原样留在正文中
        let req = chat_request(
            LlmBehavior::Default.model(),
            JsonMode::None,
            Some(LlmScenario::ThinkBlock.image(32, 32)),
        );
        let mut log = CallLog::new();
        c.llm.chat(&ep, &req, &mut log, &cancel()).unwrap();
        let e = log.attempts[0].extracted.as_ref().unwrap();
        assert!(
            e.content.as_deref().unwrap().starts_with("<think>"),
            "{e:?}"
        );
        match protocol {
            LlmProtocol::OpenAi => assert_eq!(e.reasoning, None),
            // mock 的 Anthropic 回复总有一个 thinking 块
            LlmProtocol::Anthropic => assert!(e.reasoning.is_some()),
        }

        // 拒绝回答与截断：解析结论先按结束原因给出
        for (behavior, verdict) in [
            (LlmBehavior::Refuse, LlmReplyVerdict::Refused),
            (LlmBehavior::Truncate, LlmReplyVerdict::Truncated),
        ] {
            let mut log = CallLog::new();
            c.llm
                .chat(
                    &ep,
                    &chat_request(behavior.model(), JsonMode::None, None),
                    &mut log,
                    &cancel(),
                )
                .unwrap();
            assert_eq!(log.attempts[0].extracted.as_ref().unwrap().verdict, verdict);
        }

        // 401：上游回显的凭据在回复体中被替换
        let mut log = CallLog::new();
        let wrong = endpoint(&mock, protocol, Some("sk-wrong-value"));
        let _ = c.llm.chat(
            &wrong,
            &chat_request("mock/default", JsonMode::None, None),
            &mut log,
            &cancel(),
        );
        let a = &log.attempts[0];
        assert_eq!(a.response.status, Some(401));
        assert!(a.extracted.is_none());
        let body = a.response.body.as_deref().unwrap();
        assert!(
            !body.contains("sk-wrong-value") && body.contains("***"),
            "{body}"
        );
    }

    // 传输重试：每次尝试都记下；之后的是 retry；修复轮由调用方标记
    let (c, _) = clients();
    let mock = MockLlm::start().unwrap();
    let mut ep = endpoint(&mock, LlmProtocol::OpenAi, None);
    let req = chat_request(LlmBehavior::ServerError.model(), JsonMode::None, None);
    let mut log = CallLog::new();
    assert!(
        c.llm
            .chat(retrying(&mut ep), &req, &mut log, &cancel())
            .is_err()
    );
    let kinds: Vec<_> = log.attempts.iter().map(|a| a.kind).collect();
    assert_eq!(
        kinds,
        [
            CallAttemptKind::Initial,
            CallAttemptKind::Retry,
            CallAttemptKind::Retry
        ]
    );
    assert!(log.attempts.iter().all(|a| a.response.status == Some(500)
        && a.extracted.is_none()
        && a.request.body == log.attempts[0].request.body));
    log.next_is_repair();
    let req = chat_request(LlmBehavior::RateLimitedOnce.model(), JsonMode::None, None);
    c.llm
        .chat(retrying(&mut ep), &req, &mut log, &cancel())
        .unwrap();
    let kinds: Vec<_> = log.attempts[3..].iter().map(|a| a.kind).collect();
    assert_eq!(kinds, [CallAttemptKind::Repair, CallAttemptKind::Retry]);
    assert_eq!(log.attempts[3].response.status, Some(429));
    assert_eq!(log.attempts[4].response.status, Some(200));
    assert!(log.attempts[4].extracted.is_some());
    log.set_verdict(LlmReplyVerdict::NotJson);
    assert_eq!(
        log.attempts[4].extracted.as_ref().unwrap().verdict,
        LlmReplyVerdict::NotJson
    );

    // 连接失败：没有状态与回复体，带说明
    let mut ep = llm_endpoint(LlmProtocol::OpenAi, "http://127.0.0.1:9/v1".into(), None);
    ep.retry = false;
    let mut log = CallLog::new();
    assert!(c.llm.chat(&ep, &req, &mut log, &cancel()).is_err());
    let a = &log.attempts[0];
    assert_eq!(
        (
            a.response.status,
            a.response.body.as_deref(),
            a.response.body_bytes
        ),
        (None, None, 0)
    );
    assert!(a.response.error.is_some());

    // 取消：发出请求之前就结束时没有尝试
    let flag = cancel();
    flag.store(true, std::sync::atomic::Ordering::SeqCst);
    let mut log = CallLog::new();
    assert!(matches!(
        c.llm.chat(&ep, &req, &mut log, &flag),
        Err(RemoteError::Cancelled)
    ));
    assert!(log.attempts.is_empty());
}

/// 发出的请求体中的图像数据（按出现的顺序）：OpenAI 的 data URL，Anthropic 的 base64。
fn sent_image_data(sent: &Value, protocol: LlmProtocol) -> Vec<String> {
    let field = match protocol {
        LlmProtocol::OpenAi => "/image_url/url",
        LlmProtocol::Anthropic => "/source/data",
    };
    sent["messages"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|m| m["content"].as_array())
        .flatten()
        .filter_map(|part| part.pointer(field).and_then(Value::as_str))
        .map(str::to_string)
        .collect()
}

/// 把记录的请求体中的占位换回发出的图像数据（按 sha256 对应到图像清单的下标）。
fn restore(shown: &str, sent: &Value, protocol: LlmProtocol, log: &CallLog) -> String {
    use base64::Engine;
    let mut restored = shown.to_string();
    for data in sent_image_data(sent, protocol) {
        let b64 = data.trim_start_matches("data:image/jpeg;base64,");
        let jpeg = base64::engine::general_purpose::STANDARD
            .decode(b64)
            .unwrap();
        let index = log
            .images
            .iter()
            .find(|i| i.sha256 == sha256_of(&jpeg))
            .expect("the image is listed")
            .index;
        restored = restored.replace(
            &json!({ "$image": index }).to_string(),
            &Value::from(data).to_string(),
        );
    }
    restored
}

/// 修复轮（带 assistant 消息）与多张图像：两种协议下每次请求的记录把占位换回图像数据，都得到发出的字节；
/// 修复轮再次发送的图像不重复列出。
#[test]
fn placeholders_restore_the_sent_bytes_in_repair_rounds() {
    let mock = MockLlm::start().unwrap();
    let (c, _) = clients();
    for protocol in LlmProtocol::ALL {
        mock.reset();
        let ep = endpoint(&mock, protocol, None);
        let mut req = chat_request(
            LlmBehavior::Default.model(),
            JsonMode::JsonSchema,
            Some(LlmScenario::FixOnRepair.image(40, 24)),
        );
        req.messages[1].parts.insert(
            1,
            Part::Image {
                image: Arc::new(LlmScenario::Default.image(24, 40)),
                max_edge: 1568,
            },
        );
        let mut log = CallLog::new();
        let first = c.llm.chat(&ep, &req, &mut log, &cancel()).unwrap();
        assert!(serde_json::from_str::<Value>(&first.content).is_err());
        log.next_is_repair();
        req.messages.push(ChatMessage {
            role: Role::Assistant,
            parts: vec![Part::Text(first.content)],
        });
        req.messages.push(ChatMessage {
            role: Role::User,
            parts: vec![Part::Text(
                "That was not valid JSON. Reply with the JSON object only.".into(),
            )],
        });
        c.llm.chat(&ep, &req, &mut log, &cancel()).unwrap();
        let kinds: Vec<_> = log.attempts.iter().map(|a| a.kind).collect();
        assert_eq!(kinds, [CallAttemptKind::Initial, CallAttemptKind::Repair]);
        assert_eq!(log.images.len(), 2, "{protocol:?}");
        let path = match protocol {
            LlmProtocol::OpenAi => OPENAI_CHAT,
            LlmProtocol::Anthropic => ANTHROPIC_MESSAGES,
        };
        let calls = mock.stats().calls_to(path);
        assert_eq!(calls.len(), 2);
        for (attempt, call) in log.attempts.iter().zip(&calls) {
            let sent: Value = serde_json::from_slice(&call.body).unwrap();
            let data = sent_image_data(&sent, protocol);
            assert_eq!(data.len(), 2);
            for d in &data {
                let b64 = d.trim_start_matches("data:image/jpeg;base64,");
                assert!(!attempt.request.body.contains(b64), "{protocol:?}");
            }
            assert_eq!(
                restore(&attempt.request.body, &sent, protocol, &log).as_bytes(),
                call.body.as_slice(),
                "{protocol:?}"
            );
        }
        let repair: Value = serde_json::from_str(&log.attempts[1].request.body).unwrap();
        assert!(
            repair["messages"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m["role"] == "assistant"),
            "{repair}"
        );
    }
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

/// 上游在错误回复中回显整个请求体与凭据（422）：调用记录的回复体与错误信息中都没有图像数据与凭据，
/// 图像数据换成占位。
#[test]
fn echoed_request_bodies_are_replaced() {
    use base64::Engine;
    const KEY: &str = "sk-echo-secret-0123456789";
    let (c, _) = clients();
    let image = LlmScenario::Default.image(64, 48);
    let jpeg = c.llm.encode_image(&image, 1568).unwrap();
    let b64 = base64::engine::general_purpose::STANDARD.encode(&jpeg);
    let probe = &b64[..40];
    for protocol in LlmProtocol::ALL {
        let base = echo_server(422, 1);
        let base = match protocol {
            LlmProtocol::OpenAi => format!("{base}/v1"),
            LlmProtocol::Anthropic => base,
        };
        let ep = llm_endpoint(protocol, base, Some(KEY));
        let req = descrit_app::ChatRequest {
            model: "m".into(),
            json_mode: JsonMode::None,
            schema: None,
            max_output_tokens: 64,
            messages: vec![ChatMessage {
                role: Role::User,
                parts: vec![
                    Part::Image {
                        image: Arc::new(image.clone()),
                        max_edge: 1568,
                    },
                    Part::Text("Describe the image.".into()),
                ],
            }],
        };
        let mut log = CallLog::new();
        let err = c.llm.chat(&ep, &req, &mut log, &cancel()).unwrap_err();
        let RemoteError::Rejected {
            status: 422,
            message,
        } = &err
        else {
            panic!("{err:?}");
        };
        assert!(
            !message.contains(probe)
                && !message.contains(KEY)
                && message.contains(r#"{"$image":0}"#),
            "{message}"
        );
        assert_eq!(log.attempts.len(), 1);
        assert_eq!(log.images.len(), 1);
        let body = log.attempts[0].response.body.as_deref().unwrap();
        assert!(
            !body.contains(probe) && !body.contains(KEY) && !body.contains("base64,"),
            "{body}"
        );
        assert!(
            body.contains(r#""key":"***""#) && body.contains(r#"{"$image":0}"#),
            "{body}"
        );
        // 回显的请求体与记录的请求体只差在图像数据所在的字符串（回显中占位在原来的引号之内）
        let echo = body.split_once(r#","echo":"#).unwrap().1;
        let echo = echo.strip_suffix('}').unwrap();
        let shown = &log.attempts[0].request.body;
        assert_eq!(
            echo,
            shown.replace(r#"{"$image":0}"#, r#""{"$image":0}""#),
            "{protocol:?}"
        );
        let text = format!("{log:?} {err:?}");
        assert!(!text.contains(probe) && !text.contains(KEY));
    }
}
