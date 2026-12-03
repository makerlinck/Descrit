//! 区域客户端对 mock 的往返：`/info` 与 `/locate` 的形态、宽容的解析、提供方级的行为、重试与取消。

mod common;

use std::time::Duration;

use base64::Engine;
use common::*;
use descrit_app::{CallLog, Limiter, RegionCall, RemoteError, UnavailableKind};
use descrit_domain::{
    REGION_PROTOCOL, RegionBox, RegionInfo, RegionQuery, RegionQueryKind, RegionStatus,
};
use descrit_llm::mock::{
    MOCK_REGION_MODEL, MOCK_REGION_REVISION, MockRegion, MockRegionOptions, RegionBehavior,
    RegionScenario,
};
use serde_json::json;

fn queries() -> Vec<RegionQuery> {
    [
        ("q1", "red umbrella", RegionQueryKind::Term),
        ("q2", "a sleeping cat", RegionQueryKind::Custom),
        ("q3", "watermark", RegionQueryKind::Watermark),
        ("q4", "text", RegionQueryKind::Text),
        ("q5", "border", RegionQueryKind::Border),
    ]
    .into_iter()
    .map(|(id, text, kind)| RegionQuery {
        id: id.into(),
        text: text.into(),
        kind,
    })
    .collect()
}

fn locate(
    mock: &MockRegion,
    behavior: RegionBehavior,
    scenario: RegionScenario,
) -> Result<RegionCall, RemoteError> {
    let (c, _) = clients();
    let ep = region_endpoint(mock.url(behavior), None);
    c.region.locate(
        &ep,
        &scenario.image(200, 100),
        64,
        &queries(),
        4,
        &mut CallLog::new(),
        &cancel(),
    )
}

#[test]
fn info_round_trip() {
    let mock = MockRegion::start_with(MockRegionOptions {
        api_key: Some("rk-secret".into()),
        ..MockRegionOptions::default()
    })
    .unwrap();
    let (c, _) = clients();
    let ep = region_endpoint(mock.base_url(), Some("rk-secret"));
    let info = c.region.info(&ep, &cancel()).unwrap();
    assert_eq!(
        info,
        RegionInfo {
            protocol: REGION_PROTOCOL.into(),
            model: MOCK_REGION_MODEL.into(),
            revision: Some(MOCK_REGION_REVISION.into()),
            adapter: Some("descrit-mock".into()),
            max_queries: 32,
            max_image_edge: Some(1280),
        }
    );
    let call = &mock.stats().calls_to("/info")[0];
    assert_eq!(call.method, "GET");
    assert_eq!(call.header("authorization"), Some("Bearer rk-secret"));

    // 凭据不对：401，错误信息中回显的凭据被替换为 ***
    let ep = region_endpoint(mock.base_url(), Some("rk-wrong-value"));
    match c.region.info(&ep, &cancel()) {
        Err(RemoteError::Auth {
            status: 401,
            message,
        }) => {
            assert!(
                message.contains("***") && !message.contains("rk-wrong-value"),
                "{message}"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn info_problems_are_reported() {
    let mock = MockRegion::start().unwrap();
    let (c, _) = clients();
    let info = |b| {
        c.region
            .info(&region_endpoint(mock.url(b), None), &cancel())
    };
    assert_eq!(
        info(RegionBehavior::OldProtocol),
        Err(RemoteError::ProtocolUnsupported("descrit.region.v0".into()))
    );
    for b in [
        RegionBehavior::InfoMissingFields,
        RegionBehavior::Garbage,
        RegionBehavior::Oversized,
    ] {
        assert!(matches!(info(b), Err(RemoteError::BadResponse(_))), "{b:?}");
    }
    assert!(matches!(
        info(RegionBehavior::Unauthorized),
        Err(RemoteError::Auth { status: 401, .. })
    ));
    let ep = region_endpoint(format!("{}/no-such-prefix", mock.base_url()), None);
    assert!(matches!(
        c.region.info(&ep, &cancel()),
        Err(RemoteError::NotFound { status: 404, .. })
    ));
}

#[test]
fn locate_round_trip() {
    let mock = MockRegion::start().unwrap();
    let call = locate(&mock, RegionBehavior::Default, RegionScenario::Default).unwrap();
    let sent = call.sent_image;
    assert_eq!((sent.width, sent.height), (64, 32));
    assert_eq!(call.attempts, 1);
    let reply = &call.reply;
    assert_eq!(reply.model, MOCK_REGION_MODEL);
    assert_eq!(reply.revision.as_deref(), Some(MOCK_REGION_REVISION));
    assert_eq!((reply.dropped_results, reply.invalid_boxes), (0, 0));
    let ids: Vec<&str> = reply.results.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["q1", "q2", "q3", "q4", "q5"]);
    assert!(reply.results.iter().all(|r| r.status == RegionStatus::Ok));
    assert!(reply.results.iter().all(|r| r.boxes.len() == 1));
    assert_eq!(reply.results[0].boxes[0].score, Some(0.9));
    assert_eq!(reply.results[0].boxes[0].text, None);
    assert_eq!(
        reply.results[2].boxes[0].text.as_deref(),
        Some("© mock studio")
    );
    assert_eq!(reply.results[3].boxes[0].text.as_deref(), Some("MOCK TEXT"));
    assert_eq!(
        reply.results[4].boxes[0],
        RegionBox {
            bbox: [0.0, 0.0, 1.0, 1.0],
            score: None,
            text: None
        }
    );

    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
    let call = &mock.stats().calls_to("/locate")[0];
    assert_eq!(call.method, "POST");
    assert_eq!(call.header("authorization"), None);
    assert_eq!(call.header("content-type"), Some("application/json"));
    let body = call.json().unwrap();
    assert_eq!(body["protocol"], REGION_PROTOCOL);
    assert_eq!(body["max_boxes_per_query"], 4);
    assert_eq!(body["image"]["media_type"], "image/jpeg");
    assert_eq!(
        (
            body["image"]["width"].as_u64(),
            body["image"]["height"].as_u64()
        ),
        (Some(64), Some(32))
    );
    let data = body["image"]["data"].as_str().unwrap();
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(data)
        .unwrap();
    assert_eq!(jpeg.len() as u64, sent.bytes);
    assert_eq!(
        body["queries"][2],
        json!({"id": "q3", "text": "watermark", "kind": "watermark"})
    );
}

#[test]
fn locate_results_are_parsed_leniently() {
    let mock = MockRegion::start().unwrap();
    let get = |s| locate(&mock, RegionBehavior::Default, s).unwrap().reply;

    let r = get(RegionScenario::OutOfRange);
    // 坐标原样保留（夹取与丢弃在 domain 中）
    assert_eq!(r.results[0].boxes[0].bbox, [-0.2, 0.1, 1.3, 0.6]);
    assert_eq!(r.results[1].boxes[0].bbox, [-0.005, 0.2, 1.005, 0.8]);
    let r = get(RegionScenario::Inverted);
    assert_eq!(r.results[0].boxes[0].bbox, [0.7, 0.2, 0.3, 0.6]);
    let r = get(RegionScenario::QueryError);
    assert_eq!(r.results[0].status, RegionStatus::Error);
    assert_eq!(
        r.results[0].message.as_deref(),
        Some("the model output was truncated")
    );
    assert_eq!(r.results[1].status, RegionStatus::Ok);
    let r = get(RegionScenario::AllErrors);
    assert!(r.results.iter().all(|x| x.status == RegionStatus::Error));
    let r = get(RegionScenario::MissingIds);
    assert_eq!(r.dropped_results, 2);
    assert_eq!(r.results.len(), 3);
    let r = get(RegionScenario::ExtraIds);
    let ids: Vec<&str> = r.results.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(ids, ["q1", "q2", "q3", "q4", "q5", "q1", "zz9"]);
    let r = get(RegionScenario::PointsOnly);
    assert!(
        r.results
            .iter()
            .all(|x| x.boxes.is_empty() && x.points.len() == 2)
    );
    let r = get(RegionScenario::Empty);
    assert!(
        r.results
            .iter()
            .all(|x| x.status == RegionStatus::Empty && x.boxes.is_empty())
    );
    let r = get(RegionScenario::MalformedBoxes);
    assert_eq!(r.invalid_boxes, 3);
    assert_eq!(r.results[0].boxes.len(), 2);
    assert!(
        r.results[0]
            .boxes
            .iter()
            .all(|b| b.score.is_none() && b.text.is_none())
    );
    assert_eq!(r.results[0].points, vec![[0.1, 0.2]]);
    // 超发的框原样交给调用方（按 max_boxes_per_query 截断在 domain 中）
    let r = get(RegionScenario::TooManyBoxes);
    assert_eq!(r.results[0].boxes.len(), 20);
    // 可定位词条与自定义查询给出同一个框，其余照常
    let r = get(RegionScenario::SameBox);
    assert_eq!(r.results[0].boxes[0].bbox, [0.25, 0.2, 0.65, 0.7]);
    assert_eq!(r.results[1].boxes[0].bbox, r.results[0].boxes[0].bbox);
    assert_eq!(
        (r.results[0].boxes[0].score, r.results[1].boxes[0].score),
        (Some(0.9), Some(0.8))
    );
    assert_ne!(r.results[2].boxes[0].bbox, r.results[0].boxes[0].bbox);
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

#[test]
fn provider_behaviours_are_classified_and_retried() {
    let mock = MockRegion::start().unwrap();
    let image = RegionScenario::Default.image(32, 32);
    let run = |b: RegionBehavior, retry: bool| {
        let (c, sleeper) = clients();
        let mut ep = region_endpoint(mock.url(b), None);
        ep.retry = retry;
        let r = c.region.locate(
            &ep,
            &image,
            64,
            &queries(),
            4,
            &mut CallLog::new(),
            &cancel(),
        );
        (r, sleeper.waits())
    };
    let secs = Duration::from_secs;

    let (r, waits) = run(RegionBehavior::RateLimitedOnce, true);
    assert_eq!(r.unwrap().attempts, 2);
    assert_eq!(waits, [secs(3)]);
    let (r, waits) = run(RegionBehavior::RateLimited, true);
    assert!(matches!(
        r,
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::RateLimited,
            status: Some(429),
            ..
        })
    ));
    assert_eq!(waits, [secs(1), secs(1)]);
    let (r, waits) = run(RegionBehavior::Unavailable, true);
    assert!(matches!(
        r,
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Server,
            status: Some(503),
            ..
        })
    ));
    assert_eq!(waits, [secs(2), secs(2)]);
    let (r, waits) = run(RegionBehavior::ServerError, true);
    assert!(matches!(
        r,
        Err(RemoteError::Unavailable {
            status: Some(500),
            ..
        })
    ));
    assert_eq!(waits, [secs(1), secs(4)]);
    let (r, waits) = run(RegionBehavior::ServerError, false);
    assert!(r.is_err());
    assert!(waits.is_empty());
    let (r, waits) = run(RegionBehavior::Unauthorized, true);
    assert!(matches!(r, Err(RemoteError::Auth { status: 401, .. })));
    assert!(waits.is_empty());
    for b in [RegionBehavior::Garbage, RegionBehavior::Oversized] {
        let (r, waits) = run(b, true);
        assert!(matches!(r, Err(RemoteError::BadResponse(_))), "{b:?}");
        assert!(waits.is_empty());
    }

    // 超时
    let (c, _) = clients();
    let mut ep = region_endpoint(mock.url(RegionBehavior::Slow), None);
    ep.timeout = Duration::from_millis(200);
    assert!(matches!(
        c.region.locate(
            &ep,
            &image,
            64,
            &queries(),
            4,
            &mut CallLog::new(),
            &cancel()
        ),
        Err(RemoteError::Unavailable {
            kind: UnavailableKind::Timeout,
            ..
        })
    ));
    // 取消挂起的请求
    let ep = region_endpoint(mock.url(RegionBehavior::Hang), None);
    let (flag, setter) = cancel_after(Duration::from_millis(300));
    let r = c
        .region
        .locate(&ep, &image, 64, &queries(), 4, &mut CallLog::new(), &flag);
    let cancelled_at = setter.join().unwrap();
    assert_eq!(r.unwrap_err(), RemoteError::Cancelled);
    assert!(cancelled_at.elapsed() < Duration::from_secs(1));
    assert_eq!(mock.stats().shape_errors(), Vec::<String>::new());
}

#[test]
fn region_concurrency_is_limited() {
    let mock = MockRegion::start().unwrap();
    let (c, _) = clients();
    let mut ep = region_endpoint(mock.url(RegionBehavior::Slow), None);
    ep.limiter = Some(Limiter {
        key: "region:slow".into(),
        permits: 1,
        version: 0,
    });
    let handles: Vec<_> = (0..3)
        .map(|_| {
            let (c, ep) = (c.clone(), ep.clone());
            std::thread::spawn(move || {
                c.region.locate(
                    &ep,
                    &RegionScenario::Default.image(16, 16),
                    64,
                    &queries(),
                    4,
                    &mut CallLog::new(),
                    &cancel(),
                )
            })
        })
        .collect();
    for h in handles {
        h.join().unwrap().unwrap();
    }
    assert_eq!(mock.stats().max_in_flight(), 1);
    assert_eq!(mock.stats().count("/slow/locate"), 3);
}

/// 调用记录：请求体的 `image.data` 换成占位，换回之后与发出的字节相同；回复体按原文记下；不含凭据。
#[test]
fn locate_records_the_call() {
    let mock = MockRegion::start_with(MockRegionOptions {
        api_key: Some("rk-log-secret".into()),
        ..MockRegionOptions::default()
    })
    .unwrap();
    let (c, _) = clients();
    let ep = region_endpoint(mock.base_url(), Some("rk-log-secret"));
    let mut log = CallLog::new();
    let image = RegionScenario::Default.image(200, 100);
    c.region
        .locate(&ep, &image, 64, &queries(), 4, &mut log, &cancel())
        .unwrap();
    assert_eq!(log.attempts.len(), 1);
    let a = &log.attempts[0];
    let sent = mock.stats().calls_to("/locate")[0].body.clone();
    let sent_json: serde_json::Value = serde_json::from_slice(&sent).unwrap();
    let data = &sent_json["image"]["data"];
    let restored = a.request.body.replace(r#"{"$image":0}"#, &data.to_string());
    assert_eq!(restored.as_bytes(), sent.as_slice());
    assert!(a.request.url.ends_with("/locate"));
    assert_eq!(a.response.status, Some(200));
    assert!(a.response.body.as_deref().unwrap().contains("\"results\""));
    assert!(a.extracted.is_none(), "区域提供方没有提取的部分");
    let jpeg = base64::engine::general_purpose::STANDARD
        .decode(data.as_str().unwrap())
        .unwrap();
    assert_eq!(log.images.len(), 1);
    assert_eq!(log.images[0].sha256, descrit_domain::sha256_of(&jpeg));
    assert_eq!(
        (
            log.images[0].width,
            log.images[0].height,
            log.images[0].max_edge
        ),
        (64, 32, 64)
    );
    assert_eq!(c.region.encode_image(&image, 64).unwrap(), jpeg);
    assert!(!format!("{log:?}").contains("rk-log-secret"));

    // 失败（500，重试）同样记下每次尝试
    let mut ep = region_endpoint(mock.url(RegionBehavior::ServerError), Some("rk-log-secret"));
    ep.retry = true;
    let mut log = CallLog::new();
    assert!(
        c.region
            .locate(&ep, &image, 64, &queries(), 4, &mut log, &cancel())
            .is_err()
    );
    assert_eq!(log.attempts.len(), 3);
    assert!(log.attempts.iter().all(|a| a.response.status == Some(500)));
    assert_eq!(log.images.len(), 1);
}

/// 区域提供方在错误回复中回显整个请求体与凭据（422）：记录的回复体与错误信息中都没有图像数据（base64）与凭据。
#[test]
fn echoed_request_bodies_are_replaced() {
    const KEY: &str = "rk-echo-secret-0123456789";
    let (c, _) = clients();
    let image = RegionScenario::Default.image(200, 100);
    let b64 = base64::engine::general_purpose::STANDARD
        .encode(c.region.encode_image(&image, 64).unwrap());
    let probe = &b64[..40];
    let ep = region_endpoint(echo_server(422, 1), Some(KEY));
    let mut log = CallLog::new();
    let err = c
        .region
        .locate(&ep, &image, 64, &queries(), 4, &mut log, &cancel())
        .unwrap_err();
    let RemoteError::Rejected {
        status: 422,
        message,
    } = &err
    else {
        panic!("{err:?}");
    };
    assert!(
        !message.contains(probe) && !message.contains(KEY) && message.contains(r#"{"$image":0}"#),
        "{message}"
    );
    assert_eq!((log.attempts.len(), log.images.len()), (1, 1));
    let body = log.attempts[0].response.body.as_deref().unwrap();
    assert!(!body.contains(probe) && !body.contains(KEY), "{body}");
    assert!(body.contains(r#""key":"***""#) && body.contains(r#""data":"{"$image":0}""#));
    let text = format!("{log:?} {err:?}");
    assert!(!text.contains(probe) && !text.contains(KEY));
}
