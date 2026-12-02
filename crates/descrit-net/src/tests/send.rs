//! 通用请求（`Client::send`）、并发、取消与 `ConfiguredEndpoint` 的测试。

use super::*;
use crate::{HeaderValue, Limits, Request, header};

fn endpoint(base: &str) -> Policy {
    Policy::ConfiguredEndpoint {
        origin: Origin::parse(base).unwrap(),
    }
}

fn with_limits(mut request: Request, limits: Limits) -> Request {
    request.limits = limits;
    request
}

#[test]
fn client_is_shareable_across_threads() {
    fn shareable<T: Clone + Send + Sync + 'static>() {}
    shareable::<Client>();
}

#[test]
fn non_success_status_is_a_response() {
    let server = TestServer::start();
    server.route("/ok", Route::File(b"hello".to_vec()));
    server.route("/missing", Route::Status(404));
    let client = Client::new(config()).unwrap();
    let ok = client
        .send(Request::get(server.url("/ok"), endpoint(&server.base())))
        .unwrap();
    assert_eq!(ok.status, 200);
    assert_eq!(ok.body, b"hello");
    assert!(ok.is_success());
    let missing = client
        .send(Request::get(
            server.url("/missing"),
            endpoint(&server.base()),
        ))
        .unwrap();
    assert_eq!(missing.status, 404);
    assert!(!missing.is_success());
}

#[test]
fn post_bodies_follow_redirect_semantics() {
    let server = TestServer::start();
    server.route("/echo", Route::Echo);
    let statuses = [301, 302, 303, 307, 308];
    for status in statuses {
        server.route(
            &format!("/r{status}"),
            Route::RedirectStatus {
                status,
                location: "/echo".into(),
            },
        );
    }
    let client = Client::new(config()).unwrap();
    for status in statuses {
        server.clear_requests();
        let mut request = Request::post(
            server.url(&format!("/r{status}")),
            endpoint(&server.base()),
            b"{\"q\":1}".to_vec(),
        );
        request.headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/json"),
        );
        let response = client.send(request).unwrap();
        let echo = server
            .requests()
            .into_iter()
            .find(|r| r.path == "/echo")
            .unwrap();
        if matches!(status, 307 | 308) {
            assert_eq!(echo.method, "POST", "{status}");
            assert_eq!(echo.body, b"{\"q\":1}", "{status}");
            assert_eq!(echo.header("content-type"), Some("application/json"));
            assert_eq!(response.body, b"{\"q\":1}");
        } else {
            assert_eq!(echo.method, "GET", "{status}");
            assert!(echo.body.is_empty(), "{status}");
            assert_eq!(echo.header("content-type"), None, "{status}");
        }
    }
}

#[test]
fn credentials_are_not_sent_to_another_origin() {
    let a = TestServer::start();
    let b = TestServer::start();
    a.route("/same", Route::Redirect("/echo".into()));
    a.route("/cross", Route::Redirect(b.url("/echo")));
    a.route("/echo", Route::Echo);
    b.route("/echo", Route::Echo);
    let client = local_client();
    for path in ["/same", "/cross"] {
        let mut request = Request::get(a.url(path), Policy::PublicHttps);
        request.headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer SECRET-TOKEN"),
        );
        request
            .headers
            .insert("x-api-key", HeaderValue::from_static("SECRET-KEY"));
        request
            .headers
            .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        assert_eq!(client.send(request).unwrap().status, 200);
    }
    // 同一个 origin：照常带上
    let same: Vec<_> = a
        .requests()
        .into_iter()
        .filter(|r| r.path == "/echo")
        .collect();
    assert_eq!(same.len(), 1);
    assert_eq!(same[0].header("authorization"), Some("Bearer SECRET-TOKEN"));
    assert_eq!(same[0].header("x-api-key"), Some("SECRET-KEY"));
    // 另一个 origin：去掉凭据，其余照常
    let cross = b.requests();
    assert_eq!(cross.len(), 1);
    assert_eq!(cross[0].header("authorization"), None);
    assert_eq!(cross[0].header("x-api-key"), None);
    assert_eq!(cross[0].header("accept"), Some("application/json"));
}

#[test]
fn errors_and_logs_do_not_contain_headers_or_bodies() {
    let server = TestServer::start();
    server.route("/hang-redacted", Route::Hang);
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let logs = captured_logs();
    let client = local_client();
    let request = |url: String, first_byte: Option<Duration>| {
        let mut r = Request::post(url, Policy::PublicHttps, b"SECRET-BODY".to_vec());
        r.headers.insert(
            header::AUTHORIZATION,
            HeaderValue::from_static("Bearer SECRET-TOKEN"),
        );
        r.limits.first_byte = first_byte;
        r
    };
    // 连接被拒绝的请求不设 first_byte：Windows 上连接本机未监听的端口要重试约 2 秒才失败，
    // 而 first_byte 含建立连接，时限太短会先报超时
    let refused = client
        .send(request(
            format!("http://127.0.0.1:{closed_port}/v1?key=SECRET-KEY"),
            None,
        ))
        .unwrap_err();
    let timeout = client
        .send(request(
            server.url("/hang-redacted?key=SECRET-KEY"),
            Some(Duration::from_millis(300)),
        ))
        .unwrap_err();
    assert!(matches!(refused, NetError::Connect(_)), "{refused}");
    assert!(
        matches!(
            timeout,
            NetError::Timeout {
                phase: TimeoutPhase::FirstByte,
                ..
            }
        ),
        "{timeout}"
    );
    let logs = logs.text();
    assert!(logs.contains("/hang-redacted"), "{logs}");
    for text in [
        refused.to_string(),
        format!("{refused:?}"),
        timeout.to_string(),
        format!("{timeout:?}"),
        logs,
    ] {
        assert!(!text.contains("SECRET"), "{text}");
    }
    // 请求确实带了凭据与请求体
    let sent = &server.requests()[0];
    assert_eq!(sent.header("authorization"), Some("Bearer SECRET-TOKEN"));
    assert_eq!(sent.body, b"SECRET-BODY");
}

#[test]
fn response_body_limit() {
    let server = TestServer::start();
    server.route("/sized", Route::File(body(2_000)));
    server.route("/unsized", Route::Unsized(body(2_000)));
    let client = local_client();
    for path in ["/sized", "/unsized"] {
        let limited = Limits {
            max_body: 1_000,
            ..Limits::default()
        };
        let r = client.send(with_limits(
            Request::get(server.url(path), Policy::PublicHttps),
            limited,
        ));
        assert_eq!(r, Err(NetError::TooLarge { limit: 1_000 }), "{path}");
        let exact = Limits {
            max_body: 2_000,
            ..Limits::default()
        };
        let r = client.send(with_limits(
            Request::get(server.url(path), Policy::PublicHttps),
            exact,
        ));
        assert_eq!(r.unwrap().body, body(2_000), "{path}");
    }
}

#[test]
fn per_request_timeouts() {
    let server = TestServer::start();
    server.route("/hang", Route::Hang);
    server.route(
        "/stall",
        Route::Slow {
            body: body(10_000),
            chunk: 1_000,
            delay: Duration::from_secs(2),
        },
    );
    server.route(
        "/trickle",
        Route::Slow {
            body: body(10_000),
            chunk: 100,
            delay: Duration::from_millis(50),
        },
    );
    let client = local_client();
    let short = Duration::from_millis(300);
    let cases = [
        (
            "/hang",
            Limits {
                first_byte: Some(short),
                ..Limits::default()
            },
            TimeoutPhase::FirstByte,
        ),
        (
            "/stall",
            Limits {
                idle: Some(short),
                ..Limits::default()
            },
            TimeoutPhase::Idle,
        ),
        // 每块都在读空闲超时之内，但整个响应要 5 秒
        (
            "/trickle",
            Limits {
                idle: Some(Duration::from_secs(5)),
                total: Some(Duration::from_millis(500)),
                ..Limits::default()
            },
            TimeoutPhase::Total,
        ),
        // 总时长也限制等待响应头
        (
            "/hang",
            Limits {
                first_byte: Some(Duration::from_secs(10)),
                total: Some(short),
                ..Limits::default()
            },
            TimeoutPhase::Total,
        ),
    ];
    for (path, limits, phase) in cases {
        let started = Instant::now();
        let r = client.send(with_limits(
            Request::get(server.url(path), Policy::PublicHttps),
            limits,
        ));
        assert!(
            matches!(&r, Err(NetError::Timeout { phase: p, .. }) if *p == phase),
            "{path}: {r:?}"
        );
        assert!(started.elapsed() < Duration::from_secs(3), "{path}");
    }
}

/// 在另一个线程中等 `after` 后设置共享的取消标记；返回 `run` 的结果与「设置标记 → 返回」的延迟。
fn cancel_after<T>(
    flag: &Arc<AtomicBool>,
    after: Duration,
    run: impl FnOnce() -> T,
) -> (T, Duration) {
    thread::scope(|s| {
        let setter = s.spawn(|| {
            thread::sleep(after);
            let at = Instant::now();
            flag.store(true, Ordering::SeqCst);
            at
        });
        let result = run();
        let returned = Instant::now();
        let set_at = setter.join().unwrap();
        (result, returned.saturating_duration_since(set_at))
    })
}

/// 取消标记从设置到返回的延迟。实现的目标是 200 ms 以内（每 25 ms 检查一次）；断言放宽到 1 秒，因为共享的
/// CI 服务器负载高时线程调度本身就可能延迟几百毫秒，严格的断言会偶发失败而不说明实现有问题。
const CANCEL_LATENCY_LIMIT: Duration = Duration::from_secs(1);

#[test]
fn shared_cancel_flag_aborts_promptly() {
    let server = TestServer::start();
    server.route("/hang", Route::Hang);
    let data = body(2_000_000);
    server.route(
        "/slow",
        Route::Slow {
            body: data.clone(),
            chunk: 16_000,
            delay: Duration::from_millis(50),
        },
    );
    let client = local_client();

    // 通用请求：等待响应头时
    let flag = Arc::new(AtomicBool::new(false));
    let mut request = Request::get(server.url("/hang"), Policy::PublicHttps);
    request.cancel = Some(flag.clone());
    let (r, latency) = cancel_after(&flag, Duration::from_millis(300), || client.send(request));
    assert_eq!(r, Err(NetError::Cancelled));
    assert!(latency < CANCEL_LATENCY_LIMIT, "{latency:?}");

    // 下载：接收数据时（`Arc<AtomicBool>` 直接借出 `&AtomicBool`）
    let flag = Arc::new(AtomicBool::new(false));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let (r, latency) = cancel_after(&flag, Duration::from_millis(300), || {
        client.download(
            &server.url("/slow"),
            &part,
            data.len() as u64,
            &Policy::PublicHttps,
            &mut |_| {},
            &flag,
        )
    });
    assert_eq!(r, Err(NetError::Cancelled));
    assert!(latency < CANCEL_LATENCY_LIMIT, "{latency:?}");
}

#[test]
fn concurrent_requests_from_many_threads() {
    let server = TestServer::start();
    let data = body(200_000);
    // 每个下载约 0.4 秒
    server.route(
        "/file",
        Route::Slow {
            body: data.clone(),
            chunk: 50_000,
            delay: Duration::from_millis(100),
        },
    );
    let client = local_client();
    let url = server.url("/file");
    let started = Instant::now();
    thread::scope(|s| {
        let workers: Vec<_> = (0..8)
            .map(|_| {
                let client = client.clone();
                let (url, data) = (&url, &data);
                s.spawn(move || {
                    let dir = tempfile::tempdir().unwrap();
                    let part = part_in(&dir);
                    get(&client, url, &part, data.len(), &Policy::PublicHttps).unwrap();
                    assert_eq!(std::fs::read(&part).unwrap(), *data);
                })
            })
            .collect();
        for w in workers {
            w.join().unwrap();
        }
    });
    // 同时进行而不是排队：排队要 3.2 秒以上
    assert!(
        started.elapsed() < Duration::from_millis(2_500),
        "{:?}",
        started.elapsed()
    );
    assert_eq!(server.requests().len(), 8);
}

#[test]
fn configured_endpoint_rejects_link_local_and_the_like() {
    let server = TestServer::start();
    let port = server.port();
    server.route("/v1", Route::File(b"ok".to_vec()));
    // 没有测试放行：ConfiguredEndpoint 本来就允许 loopback 与私网
    let client = client_with(
        false,
        &[
            ("metadata.test", &["169.254.169.254"]),
            ("llm.test", &["127.0.0.1"]),
        ],
    );
    for base in [
        format!("http://169.254.169.254:{port}"),
        format!("http://[fe80::1]:{port}"),
        format!("http://0.0.0.0:{port}"),
        format!("http://224.0.0.1:{port}"),
        format!("http://metadata.test:{port}"),
    ] {
        let r = client.send(Request::get(format!("{base}/v1"), endpoint(&base)));
        assert!(matches!(r, Err(NetError::Blocked(_))), "{base}: {r:?}");
    }
    assert!(server.requests().is_empty());
    let base = format!("http://llm.test:{port}");
    let ok = client
        .send(Request::get(format!("{base}/v1"), endpoint(&base)))
        .unwrap();
    assert_eq!(ok.body, b"ok");
}

#[test]
fn configured_endpoint_proxy_decisions() {
    let proxy = TestServer::start();
    let target = TestServer::start();
    proxy.route("/v1", Route::File(b"via proxy".to_vec()));
    target.route("/v1", Route::File(b"direct".to_vec()));
    let port = target.port();
    let client = Client::for_tests(
        NetConfig {
            proxy: ProxySetting::Url(proxy.base()),
            ..config()
        },
        TestOptions {
            allow_local_http: false,
            lookup: Some(lookup(&[
                ("localhost", &["127.0.0.1"]),
                ("llm.test", &["127.0.0.1"]),
                ("direct.test", &["127.0.0.1"]),
            ])),
            no_proxy: "direct.test".into(),
        },
    )
    .unwrap();
    let call = |base: String| {
        client
            .send(Request::get(format!("{base}/v1"), endpoint(&base)))
            .unwrap()
            .body
    };
    // loopback 字面 IP 与 localhost：直接连接
    assert_eq!(call(target.base()), b"direct");
    assert_eq!(call(format!("http://localhost:{port}")), b"direct");
    // 其余名称按代理规则：经代理（代理收到绝对形式的请求目标）
    assert_eq!(call(format!("http://llm.test:{port}")), b"via proxy");
    assert_eq!(
        proxy.requests()[0].target,
        format!("http://llm.test:{port}/v1")
    );
    // 被 NO_PROXY 排除：直接连接
    assert_eq!(call(format!("http://direct.test:{port}")), b"direct");
    assert_eq!(proxy.requests().len(), 1);
    assert_eq!(target.requests().len(), 3);
}
