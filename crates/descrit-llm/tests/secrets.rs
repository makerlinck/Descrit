//! 凭据的明文不进日志、错误信息、Debug 输出与调用记录：全局订阅者（DEBUG 级别，含依赖经 `log` 记录的日志）
//! 收下这个测试进程的全部日志，走一遍成功、失败（上游在错误信息中回显凭据）、重试与列出模型的路径之后检查。
//! 这个文件只有一个测试，全局订阅者不影响其它测试。

mod common;

use std::io::Write;
use std::sync::{Arc, Mutex};

use common::*;
use descrit_app::{CallLog, RemoteError, Secret};
use descrit_domain::{JsonMode, LlmProtocol};
use descrit_llm::mock::{
    LlmBehavior, LlmScenario, MockLlm, MockLlmOptions, MockRegion, MockRegionOptions,
    RegionBehavior, RegionScenario,
};

const PLAIN: &str = "sk-PLAINTEXT-must-not-leak-7f3a";

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Write for Captured {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn plaintext_credentials_never_reach_logs_errors_or_debug() {
    let captured = Captured::default();
    let writer = captured.clone();
    tracing_subscriber::fmt()
        .with_max_level(tracing::Level::DEBUG)
        .with_ansi(false)
        .with_writer(move || writer.clone())
        .init();

    let llm = MockLlm::start_with(MockLlmOptions {
        api_key: Some(PLAIN.into()),
        ..MockLlmOptions::default()
    })
    .unwrap();
    let region = MockRegion::start_with(MockRegionOptions {
        api_key: Some(PLAIN.into()),
        ..MockRegionOptions::default()
    })
    .unwrap();
    let (c, _) = clients();
    let mut texts: Vec<String> = Vec::new();
    let mut check = |label: &str, text: String| {
        assert!(
            !text.contains(PLAIN),
            "{label} leaks the credential: {text}"
        );
        texts.push(text);
    };

    for protocol in LlmProtocol::ALL {
        let base = match protocol {
            LlmProtocol::OpenAi => llm.openai_base_url(),
            LlmProtocol::Anthropic => llm.anthropic_base_url(),
        };
        let mut ep = llm_endpoint(protocol, base, Some(PLAIN));
        check("endpoint", format!("{ep:?}"));
        ep.retry = true;
        let image = Some(LlmScenario::Default.image(16, 16));
        // 成功
        let mut log = CallLog::new();
        let reply = c
            .llm
            .chat(
                &ep,
                &chat_request("mock/default", JsonMode::JsonSchema, image.clone()),
                &mut log,
                &cancel(),
            )
            .unwrap();
        check("reply", format!("{reply:?}"));
        check("call log", format!("{log:?}"));
        // 上游在 401 的错误信息中回显凭据
        for model in [
            LlmBehavior::Unauthorized.model(),
            LlmBehavior::ServerError.model(),
        ] {
            let mut log = CallLog::new();
            let e = c
                .llm
                .chat(
                    &ep,
                    &chat_request(model, JsonMode::None, image.clone()),
                    &mut log,
                    &cancel(),
                )
                .unwrap_err();
            assert!(!log.attempts.is_empty());
            check("failed call log", format!("{log:?}"));
            check("error display", e.to_string());
            check("error debug", format!("{e:?}"));
            if let RemoteError::Auth { message, .. } = &e {
                assert!(message.contains("***"), "{message}");
            }
        }
        // 列出模型
        let models = c.llm.list_models(&ep, &cancel()).unwrap();
        check("models", format!("{models:?}"));
        // 凭据不对时上游回显的是那个值；它也是这个端点的凭据，同样被替换
        let wrong = format!("{PLAIN}-wrong");
        let ep = llm_endpoint(
            protocol,
            match protocol {
                LlmProtocol::OpenAi => llm.openai_base_url(),
                LlmProtocol::Anthropic => llm.anthropic_base_url(),
            },
            Some(&wrong),
        );
        let e = c.llm.list_models(&ep, &cancel()).unwrap_err();
        check("models error", format!("{e} {e:?}"));
    }

    let mut ep = region_endpoint(region.base_url(), Some(PLAIN));
    check("region endpoint", format!("{ep:?}"));
    ep.retry = true;
    let info = c.region.info(&ep, &cancel()).unwrap();
    check("region info", format!("{info:?}"));
    let queries = vec![descrit_domain::RegionQuery {
        id: "q1".into(),
        text: "watermark".into(),
        kind: descrit_domain::RegionQueryKind::Watermark,
    }];
    let image = RegionScenario::Default.image(16, 16);
    let mut log = CallLog::new();
    let call = c
        .region
        .locate(&ep, &image, 64, &queries, 4, &mut log, &cancel())
        .unwrap();
    check("region call", format!("{call:?}"));
    check("region call log", format!("{log:?}"));
    for b in [
        RegionBehavior::Unauthorized,
        RegionBehavior::ServerError,
        RegionBehavior::Garbage,
    ] {
        let mut ep = region_endpoint(region.url(b), Some(PLAIN));
        ep.retry = true;
        let mut log = CallLog::new();
        let e = c
            .region
            .locate(&ep, &image, 64, &queries, 4, &mut log, &cancel())
            .unwrap_err();
        check("region error", format!("{e} {e:?}"));
        check("failed region call log", format!("{log:?}"));
    }
    check(
        "secret",
        format!("{:?} {}", Secret::new(PLAIN), Secret::new(PLAIN)),
    );

    let logs = String::from_utf8_lossy(&captured.0.lock().unwrap()).into_owned();
    assert!(
        logs.contains("remote call failed"),
        "the logs were not captured: {logs}"
    );
    assert!(
        !logs.contains(PLAIN),
        "the logs leak the credential:\n{logs}"
    );
    // 上游确实收到了明文（否则上面的检查没有意义）
    assert!(
        llm.stats()
            .calls()
            .iter()
            .any(|c| c.header("x-api-key") == Some(PLAIN))
    );
    assert!(texts.iter().any(|t| t.contains("***")));
}
