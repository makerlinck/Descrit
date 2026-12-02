//! 下载、出站防护与脱敏的测试。只连接本机的测试服务器，不访问外部网络：用到主机名的测试都注入解析结果。

mod send;

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, TcpListener};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::testing::{Route, TestOptions, TestServer};
use crate::{
    Client, Downloaded, NetConfig, NetError, Origin, Policy, ProxySetting, TimeoutPhase,
    redact_url, validate_endpoint_base, validate_https_base,
};

fn config() -> NetConfig {
    NetConfig {
        proxy: ProxySetting::Disabled,
        ..NetConfig::new("Descrit/test")
    }
}

fn lookup(entries: &[(&str, &[&str])]) -> HashMap<String, Vec<IpAddr>> {
    entries
        .iter()
        .map(|(host, ips)| {
            (
                host.to_string(),
                ips.iter().map(|ip| ip.parse().unwrap()).collect(),
            )
        })
        .collect()
}

/// 放行本机 http 的测试客户端；不注入解析结果时只用字面 IP 的 URL。
fn local_client() -> Client {
    Client::for_tests(
        config(),
        TestOptions {
            allow_local_http: true,
            ..TestOptions::default()
        },
    )
    .unwrap()
}

fn client_with(allow_local_http: bool, entries: &[(&str, &[&str])]) -> Client {
    Client::for_tests(
        config(),
        TestOptions {
            allow_local_http,
            lookup: Some(lookup(entries)),
            no_proxy: String::new(),
        },
    )
    .unwrap()
}

fn body(len: usize) -> Vec<u8> {
    (0..len).map(|i| (i * 31 % 251) as u8).collect()
}

fn part_in(dir: &tempfile::TempDir) -> PathBuf {
    dir.path().join("file.part")
}

fn write_part(path: &Path, bytes: &[u8]) {
    std::fs::write(path, bytes).unwrap();
}

fn get(
    client: &Client,
    url: &str,
    part: &Path,
    expected: usize,
    policy: &Policy,
) -> Result<Downloaded, NetError> {
    let cancel = AtomicBool::new(false);
    client.download(url, part, expected as u64, policy, &mut |_| {}, &cancel)
}

fn ranges(server: &TestServer) -> Vec<Option<String>> {
    server.requests().into_iter().map(|r| r.range).collect()
}

fn is_blocked(r: &Result<Downloaded, NetError>) -> bool {
    matches!(r, Err(NetError::Blocked(_)))
}

// ---- 下载与续传 ----

#[test]
fn downloads_a_file_and_reports_progress() {
    let server = TestServer::start();
    let data = body(300_000);
    server.route("/file", Route::File(data.clone()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let cancel = AtomicBool::new(false);
    let mut seen = Vec::new();
    let done = local_client()
        .download(
            &server.url("/file"),
            &part,
            data.len() as u64,
            &Policy::PublicHttps,
            &mut |n| seen.push(n),
            &cancel,
        )
        .unwrap();
    assert_eq!(
        done,
        Downloaded {
            len: 300_000,
            fetched: 300_000,
            resumed_from: 0
        }
    );
    assert_eq!(std::fs::read(&part).unwrap(), data);
    assert_eq!(seen.first(), Some(&0));
    assert_eq!(seen.last(), Some(&300_000));
    assert!(seen.windows(2).all(|w| w[0] <= w[1]), "{seen:?}");
    assert_eq!(ranges(&server), vec![None]);
}

#[test]
fn resumes_a_partial_download_with_range() {
    let server = TestServer::start();
    let data = body(100_000);
    server.route("/file", Route::File(data.clone()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &data[..30_000]);
    let done = get(
        &local_client(),
        &server.url("/file"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(
        done,
        Downloaded {
            len: 100_000,
            fetched: 70_000,
            resumed_from: 30_000
        }
    );
    assert_eq!(std::fs::read(&part).unwrap(), data);
    assert_eq!(ranges(&server), vec![Some("bytes=30000-".to_string())]);
}

#[test]
fn server_without_range_support_restarts_from_zero() {
    let server = TestServer::start();
    let data = body(50_000);
    server.route("/file", Route::NoRange(data.clone()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    // 已有的部分与服务器上的内容不同：必须被截断，而不是拼在前面
    write_part(&part, &[0xAA; 20_000]);
    let done = get(
        &local_client(),
        &server.url("/file"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(done.resumed_from, 0);
    assert_eq!(done.fetched, 50_000);
    assert_eq!(std::fs::read(&part).unwrap(), data);
    assert_eq!(ranges(&server), vec![Some("bytes=20000-".to_string())]);
}

#[test]
fn range_not_satisfiable_truncates_and_retries_once() {
    let server = TestServer::start();
    server.route("/file", Route::Status(416));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &[1; 10]);
    let err = get(
        &local_client(),
        &server.url("/file"),
        &part,
        100,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert!(matches!(err, NetError::Status { status: 416, .. }), "{err}");
    assert_eq!(ranges(&server), vec![Some("bytes=10-".to_string()), None]);
    assert_eq!(std::fs::metadata(&part).unwrap().len(), 0);
}

#[test]
fn invalid_content_range_restarts_from_zero() {
    let server = TestServer::start();
    let data = body(10_000);
    server.route("/file", Route::WrongContentRange(data.clone()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &data[..4_000]);
    let done = get(
        &local_client(),
        &server.url("/file"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(done.resumed_from, 0);
    assert_eq!(std::fs::read(&part).unwrap(), data);
    assert_eq!(ranges(&server), vec![Some("bytes=4000-".to_string()), None]);
}

#[test]
fn complete_partial_needs_no_request() {
    let server = TestServer::start();
    let data = body(1_000);
    server.route("/file", Route::File(data.clone()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &data);
    let done = get(
        &local_client(),
        &server.url("/file"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(
        done,
        Downloaded {
            len: 1_000,
            fetched: 0,
            resumed_from: 1_000
        }
    );
    assert!(server.requests().is_empty());
}

#[test]
fn partial_longer_than_expected_is_discarded() {
    let server = TestServer::start();
    let data = body(1_000);
    server.route("/file", Route::File(data.clone()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &[7; 1_500]);
    let done = get(
        &local_client(),
        &server.url("/file"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(done.resumed_from, 0);
    assert_eq!(std::fs::read(&part).unwrap(), data);
    assert_eq!(ranges(&server), vec![None]);
}

#[test]
fn larger_content_length_is_rejected_before_writing() {
    let server = TestServer::start();
    server.route("/file", Route::File(body(1_000)));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let err = get(
        &local_client(),
        &server.url("/file"),
        &part,
        500,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert_eq!(err, NetError::TooLarge { limit: 500 });
    assert!(err.is_content_mismatch());
    assert_eq!(std::fs::metadata(&part).unwrap().len(), 0);
}

#[test]
fn larger_stream_without_length_is_cut_off() {
    let server = TestServer::start();
    server.route("/file", Route::Unsized(body(100_000)));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let err = get(
        &local_client(),
        &server.url("/file"),
        &part,
        50_000,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert_eq!(err, NetError::TooLarge { limit: 50_000 });
    // 超出的部分不写入
    assert!(std::fs::metadata(&part).unwrap().len() <= 50_000);
}

#[test]
fn shorter_response_is_a_length_mismatch() {
    let server = TestServer::start();
    server.route("/file", Route::File(body(400)));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let client = local_client();
    let err = get(
        &client,
        &server.url("/file"),
        &part,
        500,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert_eq!(
        err,
        NetError::Length {
            expected: 500,
            actual: 400
        }
    );
    assert!(err.is_content_mismatch());
}

/// 没有 Content-Length 的响应提前结束（以关闭连接表示结束，看不出是断线）：按连接错误处理，保留已下载的部分，
/// 之后从那里续传。
#[test]
fn unsized_response_cut_short_is_a_connection_error_and_resumes() {
    let server = TestServer::start();
    let data = body(500);
    server.route("/file", Route::Unsized(data[..400].to_vec()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let client = local_client();
    let err = get(
        &client,
        &server.url("/file"),
        &part,
        500,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert!(matches!(err, NetError::Connect(_)), "{err:?}");
    assert!(!err.is_content_mismatch());
    assert_eq!(std::fs::read(&part).unwrap(), &data[..400]);

    server.route("/file", Route::File(data.clone()));
    let done = get(
        &client,
        &server.url("/file"),
        &part,
        500,
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!((done.resumed_from, done.fetched), (400, 100));
    assert_eq!(std::fs::read(&part).unwrap(), data);
}

#[test]
fn total_length_in_content_range_must_match() {
    let server = TestServer::start();
    // 服务器上的文件比预期长：续传时 Content-Range 的总长度就能看出来
    server.route("/file", Route::File(body(2_000)));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &body(2_000)[..100]);
    let err = get(
        &local_client(),
        &server.url("/file"),
        &part,
        1_000,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert_eq!(err, NetError::TooLarge { limit: 1_000 });
}

#[test]
fn interrupted_download_keeps_the_part_and_resumes_later() {
    let server = TestServer::start();
    let data = body(100_000);
    server.route(
        "/file",
        Route::Truncate {
            body: data.clone(),
            after: 40_000,
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let client = local_client();
    let err = get(
        &client,
        &server.url("/file"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert!(matches!(err, NetError::Connect(_)), "{err}");
    assert!(!err.is_content_mismatch());
    let kept = std::fs::metadata(&part).unwrap().len();
    assert!(kept > 0 && kept <= 40_000, "{kept}");

    server.route("/file", Route::File(data.clone()));
    let done = get(
        &client,
        &server.url("/file"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(done.resumed_from, kept);
    assert_eq!(std::fs::read(&part).unwrap(), data);
}

#[test]
fn unexpected_status_keeps_the_part() {
    let server = TestServer::start();
    server.route("/file", Route::Status(503));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &[3; 10]);
    let err = get(
        &local_client(),
        &server.url("/file"),
        &part,
        100,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert!(matches!(err, NetError::Status { status: 503, .. }), "{err}");
    assert_eq!(std::fs::metadata(&part).unwrap().len(), 10);
    // 404 等也是 Status
    let err = get(
        &local_client(),
        &server.url("/nothing"),
        &part,
        100,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert!(matches!(err, NetError::Status { status: 404, .. }), "{err}");
}

// ---- 取消与超时 ----

/// 在另一个线程中等 `after` 后设置取消标记，返回下载结果与整个调用的耗时。
fn download_and_cancel(
    url: &str,
    part: &Path,
    expected: usize,
    after: Duration,
) -> (Result<Downloaded, NetError>, Duration) {
    let client = local_client();
    let cancel = AtomicBool::new(false);
    let started = Instant::now();
    let result = thread::scope(|s| {
        s.spawn(|| {
            thread::sleep(after);
            cancel.store(true, Ordering::SeqCst);
        });
        client.download(
            url,
            part,
            expected as u64,
            &Policy::PublicHttps,
            &mut |_| {},
            &cancel,
        )
    });
    (result, started.elapsed())
}

#[test]
fn cancel_while_receiving_returns_promptly() {
    let server = TestServer::start();
    let data = body(2_000_000);
    // 整个文件要 6 秒以上
    server.route(
        "/file",
        Route::Slow {
            body: data.clone(),
            chunk: 16_000,
            delay: Duration::from_millis(50),
        },
    );
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let (result, elapsed) = download_and_cancel(
        &server.url("/file"),
        &part,
        data.len(),
        Duration::from_millis(400),
    );
    assert_eq!(result, Err(NetError::Cancelled));
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
    let kept = std::fs::metadata(&part).unwrap().len();
    assert!(kept > 0 && kept < data.len() as u64, "{kept}");
}

#[test]
fn cancel_while_waiting_for_the_response_returns_promptly() {
    let server = TestServer::start();
    server.route("/hang", Route::Hang);
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let (result, elapsed) =
        download_and_cancel(&server.url("/hang"), &part, 100, Duration::from_millis(200));
    assert_eq!(result, Err(NetError::Cancelled));
    assert!(elapsed < Duration::from_secs(2), "{elapsed:?}");
}

#[test]
fn cancelled_before_start_sends_nothing() {
    let server = TestServer::start();
    server.route("/file", Route::File(body(100)));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let cancel = AtomicBool::new(true);
    let result = local_client().download(
        &server.url("/file"),
        &part,
        100,
        &Policy::PublicHttps,
        &mut |_| {},
        &cancel,
    );
    assert_eq!(result, Err(NetError::Cancelled));
    assert!(server.requests().is_empty());
}

#[test]
fn idle_connection_times_out() {
    let server = TestServer::start();
    server.route("/hang", Route::Hang);
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let client = Client::for_tests(
        NetConfig {
            read_timeout: Duration::from_millis(300),
            ..config()
        },
        TestOptions {
            allow_local_http: true,
            ..TestOptions::default()
        },
    )
    .unwrap();
    let started = Instant::now();
    let err = get(
        &client,
        &server.url("/hang"),
        &part,
        100,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Timeout {
                phase: TimeoutPhase::FirstByte,
                ..
            }
        ),
        "{err}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
}

// ---- 重定向 ----

#[test]
fn follows_redirects_and_resends_range() {
    let server = TestServer::start();
    let data = body(5_000);
    server.route("/r1", Route::Redirect("/r2".into()));
    server.route("/r2", Route::Redirect(server.url("/file")));
    server.route("/file", Route::File(data.clone()));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    write_part(&part, &data[..1_000]);
    let done = get(
        &local_client(),
        &server.url("/r1"),
        &part,
        data.len(),
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(done.resumed_from, 1_000);
    assert_eq!(std::fs::read(&part).unwrap(), data);
    let requests = server.requests();
    assert_eq!(
        requests.iter().map(|r| r.path.as_str()).collect::<Vec<_>>(),
        ["/r1", "/r2", "/file"]
    );
    assert!(
        requests
            .iter()
            .all(|r| r.range.as_deref() == Some("bytes=1000-"))
    );
}

#[test]
fn at_most_five_redirects() {
    let server = TestServer::start();
    for i in 0..6 {
        server.route(&format!("/h{i}"), Route::Redirect(format!("/h{}", i + 1)));
    }
    server.route("/h6", Route::File(body(10)));
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let client = local_client();
    // /h1 → … → /h6：5 次
    assert!(get(&client, &server.url("/h1"), &part, 10, &Policy::PublicHttps).is_ok());
    std::fs::remove_file(&part).unwrap();
    server.clear_requests();
    // /h0 → … → /h6：6 次
    let err = get(&client, &server.url("/h0"), &part, 10, &Policy::PublicHttps).unwrap_err();
    assert!(
        matches!(&err, NetError::Blocked(m) if m.contains("redirects")),
        "{err}"
    );
    assert_eq!(server.requests().len(), 6);
    assert!(server.requests().iter().all(|r| r.path != "/h6"));
}

#[test]
fn every_redirect_hop_is_checked() {
    let server = TestServer::start();
    let port = server.port();
    server.route("/file", Route::File(body(10)));
    server.route(
        "/to-private-ip",
        Route::Redirect("http://10.0.0.1/file".into()),
    );
    server.route("/to-ftp", Route::Redirect("ftp://127.0.0.1/file".into()));
    server.route(
        "/to-private-name",
        Route::Redirect(format!("http://intranet.test:{port}/file")),
    );
    server.route(
        "/to-local-name",
        Route::Redirect(format!("http://files.test:{port}/file")),
    );
    let client = client_with(
        true,
        &[
            ("intranet.test", &["192.168.1.20"]),
            ("files.test", &["127.0.0.1"]),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    for path in ["/to-private-ip", "/to-ftp", "/to-private-name"] {
        let r = get(&client, &server.url(path), &part, 10, &Policy::PublicHttps);
        assert!(is_blocked(&r), "{path}: {r:?}");
    }
    // 测试客户端放行解析到 loopback 的名称
    assert!(
        get(
            &client,
            &server.url("/to-local-name"),
            &part,
            10,
            &Policy::PublicHttps
        )
        .is_ok()
    );
    assert_eq!(
        server
            .requests()
            .iter()
            .filter(|r| r.path == "/file")
            .count(),
        1
    );
}

#[test]
fn configured_endpoint_follows_only_same_origin_redirects() {
    let a = TestServer::start();
    let b = TestServer::start();
    a.route("/same", Route::Redirect("/file".into()));
    a.route("/cross", Route::Redirect(b.url("/file")));
    a.route("/file", Route::File(body(10)));
    b.route("/file", Route::File(body(10)));
    // 正式客户端（没有测试放行）：ConfiguredEndpoint 允许 http 与 loopback
    let client = Client::new(config()).unwrap();
    let policy = Policy::ConfiguredEndpoint {
        origin: Origin::parse(&a.base()).unwrap(),
    };
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    assert!(get(&client, &a.url("/same"), &part, 10, &policy).is_ok());
    std::fs::remove_file(&part).unwrap();
    let r = get(&client, &a.url("/cross"), &part, 10, &policy);
    assert!(is_blocked(&r), "{r:?}");
    let r = get(&client, &b.url("/file"), &part, 10, &policy);
    assert!(is_blocked(&r), "{r:?}");
    assert!(b.requests().is_empty());
    // 同一个客户端，PublicHttps 仍然拒绝 http
    let r = get(&client, &a.url("/file"), &part, 10, &Policy::PublicHttps);
    assert!(is_blocked(&r), "{r:?}");
}

// ---- 出站防护 ----

#[test]
fn public_https_guard_without_test_allowance() {
    let server = TestServer::start();
    let port = server.port();
    server.route("/file", Route::File(body(10)));
    let client = client_with(
        false,
        &[
            ("intranet.test", &["10.0.0.1", "192.168.1.1"]),
            ("loop.test", &["127.0.0.1"]),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    for url in [
        server.url("/file"),
        format!("https://127.0.0.1:{port}/file"),
        format!("https://[::1]:{port}/file"),
        format!("https://localhost:{port}/file"),
        format!("https://intranet.test:{port}/file"),
        format!("https://loop.test:{port}/file"),
    ] {
        let r = get(&client, &url, &part, 10, &Policy::PublicHttps);
        assert!(is_blocked(&r), "{url}: {r:?}");
    }
    assert!(server.requests().is_empty());
}

#[test]
fn connections_use_only_the_filtered_addresses() {
    let server = TestServer::start();
    let port = server.port();
    server.route("/file", Route::File(body(10)));
    // 0.0.0.0 不是公网地址，也不是 loopback：即使测试客户端也过滤掉（在 Linux 上直接连接它会到达本机的服务器）
    let client = client_with(
        true,
        &[
            ("zero.test", &["0.0.0.0"]),
            ("mixed.test", &["0.0.0.0", "10.255.255.1", "127.0.0.1"]),
        ],
    );
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let r = get(
        &client,
        &format!("http://zero.test:{port}/file"),
        &part,
        10,
        &Policy::PublicHttps,
    );
    assert!(is_blocked(&r), "{r:?}");
    assert!(server.requests().is_empty());
    // 混合的解析结果：只连接留下的地址
    let started = Instant::now();
    assert!(
        get(
            &client,
            &format!("http://mixed.test:{port}/file"),
            &part,
            10,
            &Policy::PublicHttps
        )
        .is_ok()
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert_eq!(server.requests().len(), 1);
}

#[test]
fn https_to_a_plain_http_server_is_a_tls_error() {
    // 收到 TLS ClientHello 后回一段明文 HTTP：rustls 握手失败，但不是证书的问题
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut conn, _) = listener.accept().unwrap();
        conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let _ = conn.read(&mut [0; 4096]);
        let _ = conn.write_all(b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\n\r\n");
        thread::sleep(Duration::from_millis(200));
    });
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let url = format!("https://127.0.0.1:{port}/file");
    let err = get(&local_client(), &url, &part, 10, &Policy::PublicHttps).unwrap_err();
    assert!(
        matches!(
            err,
            NetError::Tls {
                certificate: false,
                ..
            }
        ),
        "{err}"
    );
    server.join().unwrap();
}

/// 别的 crate 的测试用的 reqwest 客户端：不需要进程全局的加密后端就能创建，可以请求本机的 http 服务。
#[test]
fn reqwest_test_client_works_without_a_global_crypto_provider() {
    let server = TestServer::start();
    server.route("/f", Route::File(b"hello".to_vec()));
    let client = crate::testing::reqwest_client_builder()
        .no_proxy()
        .build()
        .unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let body = rt.block_on(async {
        client
            .get(server.url("/f"))
            .send()
            .await
            .unwrap()
            .bytes()
            .await
            .unwrap()
    });
    assert_eq!(&body[..], b"hello");
}

#[test]
fn untrusted_certificate_is_a_certificate_error() {
    use rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

    // 测试运行时生成 `localhost` 与 `127.0.0.1` 的自签名证书（不在任何信任库中），仓库中不存放私钥
    let generated =
        rcgen::generate_simple_self_signed(vec!["localhost".to_string(), "127.0.0.1".to_string()])
            .unwrap();
    let cert = generated.cert.der().clone();
    let key = PrivateKeyDer::Pkcs8(PrivatePkcs8KeyDer::from(
        generated.signing_key.serialize_der(),
    ));
    let config = rustls::ServerConfig::builder_with_provider(Arc::new(
        rustls::crypto::ring::default_provider(),
    ))
    .with_safe_default_protocol_versions()
    .unwrap()
    .with_no_client_auth()
    .with_single_cert(vec![cert], key)
    .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = thread::spawn(move || {
        let (mut tcp, _) = listener.accept().unwrap();
        tcp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut conn = rustls::ServerConnection::new(Arc::new(config)).unwrap();
        // 客户端拒绝证书后发出告警并关闭连接，握手在这里失败
        while conn.is_handshaking() {
            if conn.complete_io(&mut tcp).is_err() {
                break;
            }
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let url = format!("https://127.0.0.1:{port}/file");
    let err = get(&local_client(), &url, &part, 10, &Policy::PublicHttps).unwrap_err();
    assert!(
        matches!(
            &err,
            NetError::Tls {
                certificate: true,
                ..
            }
        ),
        "{err}"
    );
    server.join().unwrap();
}

// ---- 代理 ----

#[test]
fn proxied_requests_leave_resolution_to_the_proxy() {
    let proxy = TestServer::start();
    proxy.route("/file", Route::File(body(10)));
    // 注入的解析结果为空：目标名称一旦在本地解析就会失败
    let client = Client::for_tests(
        NetConfig {
            proxy: ProxySetting::Url(proxy.base()),
            ..config()
        },
        TestOptions {
            allow_local_http: true,
            lookup: Some(HashMap::new()),
            no_proxy: String::new(),
        },
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    assert!(
        get(
            &client,
            "http://files.test/file",
            &part,
            10,
            &Policy::PublicHttps
        )
        .is_ok()
    );
    let requests = proxy.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].target, "http://files.test/file");
    // 经代理时仍检查字面 IP
    std::fs::remove_file(&part).unwrap();
    let r = get(
        &client,
        "http://10.0.0.1/file",
        &part,
        10,
        &Policy::PublicHttps,
    );
    assert!(is_blocked(&r), "{r:?}");
    assert_eq!(proxy.requests().len(), 1);
}

/// 最小的 SOCKS5 代理（无认证，只支持 CONNECT）：记下请求的目标，总是转发到 `upstream`。
struct Socks5 {
    port: u16,
    targets: Arc<Mutex<Vec<String>>>,
}

impl Socks5 {
    fn start(upstream: std::net::SocketAddr) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let targets = Arc::new(Mutex::new(Vec::new()));
        let seen = targets.clone();
        thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(mut client) = conn else { return };
                let seen = seen.clone();
                thread::spawn(move || {
                    let mut head = [0u8; 2];
                    client.read_exact(&mut head).unwrap();
                    let mut methods = vec![0u8; head[1] as usize];
                    client.read_exact(&mut methods).unwrap();
                    client.write_all(&[5, 0]).unwrap();
                    let mut req = [0u8; 4];
                    client.read_exact(&mut req).unwrap();
                    let host = match req[3] {
                        1 => {
                            let mut a = [0u8; 4];
                            client.read_exact(&mut a).unwrap();
                            std::net::Ipv4Addr::from(a).to_string()
                        }
                        3 => {
                            let mut len = [0u8; 1];
                            client.read_exact(&mut len).unwrap();
                            let mut name = vec![0u8; len[0] as usize];
                            client.read_exact(&mut name).unwrap();
                            String::from_utf8(name).unwrap()
                        }
                        4 => {
                            let mut a = [0u8; 16];
                            client.read_exact(&mut a).unwrap();
                            std::net::Ipv6Addr::from(a).to_string()
                        }
                        other => panic!("address type {other}"),
                    };
                    let mut port = [0u8; 2];
                    client.read_exact(&mut port).unwrap();
                    seen.lock()
                        .unwrap()
                        .push(format!("{host}:{}", u16::from_be_bytes(port)));
                    let upstream = std::net::TcpStream::connect(upstream).unwrap();
                    client.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
                    let (mut a, mut b) =
                        (client.try_clone().unwrap(), upstream.try_clone().unwrap());
                    let (mut c, mut d) = (upstream, client);
                    let t = thread::spawn(move || {
                        let _ = std::io::copy(&mut a, &mut b);
                        let _ = b.shutdown(std::net::Shutdown::Write);
                    });
                    let _ = std::io::copy(&mut c, &mut d);
                    let _ = d.shutdown(std::net::Shutdown::Write);
                    let _ = t.join();
                });
            }
        });
        Self { port, targets }
    }

    fn targets(&self) -> Vec<String> {
        self.targets.lock().unwrap().clone()
    }
}

/// socks5h：目标由代理解析（本地的解析结果为空也能下载）；socks5：在本机经本 crate 的解析器解析，非公网的
/// 解析结果被拦截，不会发给代理。
#[test]
fn socks5_proxies() {
    let upstream = TestServer::start();
    upstream.route("/file", Route::File(body(10)));
    let upstream_addr: std::net::SocketAddr =
        format!("127.0.0.1:{}", upstream.port()).parse().unwrap();
    let socks = Socks5::start(upstream_addr);
    let client = |scheme: &str, lookup: HashMap<String, Vec<IpAddr>>| {
        Client::for_tests(
            NetConfig {
                proxy: ProxySetting::parse(Some(&format!("{scheme}://127.0.0.1:{}", socks.port)))
                    .unwrap(),
                ..config()
            },
            TestOptions {
                allow_local_http: true,
                lookup: Some(lookup),
                no_proxy: String::new(),
            },
        )
        .unwrap()
    };
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);

    let remote = client("socks5h", HashMap::new());
    assert_eq!(
        remote.proxy_for("http://files.test/file", &Policy::PublicHttps),
        Some(format!("socks5h://127.0.0.1:{}/", socks.port))
    );
    get(
        &remote,
        "http://files.test/file",
        &part,
        10,
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(socks.targets(), ["files.test:80"]);

    let local = client(
        "socks5",
        lookup(&[
            ("files.test", &["8.8.8.8"]),
            ("private.test", &["10.0.0.1"]),
        ]),
    );
    std::fs::remove_file(&part).unwrap();
    get(
        &local,
        "http://files.test/file",
        &part,
        10,
        &Policy::PublicHttps,
    )
    .unwrap();
    assert_eq!(socks.targets(), ["files.test:80", "8.8.8.8:80"]);
    std::fs::remove_file(&part).unwrap();
    let r = get(
        &local,
        "http://private.test/file",
        &part,
        10,
        &Policy::PublicHttps,
    );
    assert!(is_blocked(&r), "{r:?}");
    assert_eq!(socks.targets().len(), 2, "被拦截的目标没有发给代理");
}

#[test]
fn proxy_host_is_trusted_but_not_a_direct_target() {
    let proxy = TestServer::start();
    let port = proxy.port();
    // 没有测试放行：loopback 地址只因为是代理而被允许
    let client = Client::for_tests(
        NetConfig {
            proxy: ProxySetting::Url(format!("http://proxyhost.test:{port}")),
            ..config()
        },
        TestOptions {
            allow_local_http: false,
            lookup: Some(lookup(&[("proxyhost.test", &["127.0.0.1"])])),
            no_proxy: "proxyhost.test".into(),
        },
    )
    .unwrap();
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    // 经代理建立隧道：代理（测试服务器）收到 CONNECT，返回 404，隧道失败
    let r = get(
        &client,
        "https://files.test/file",
        &part,
        10,
        &Policy::PublicHttps,
    );
    assert!(matches!(r, Err(NetError::Connect(_))), "{r:?}");
    assert_eq!(
        proxy.requests().first().map(|r| r.target.as_str()),
        Some("files.test:443")
    );
    // 被 NO_PROXY 排除、直接连接代理主机：拒绝
    let r = get(
        &client,
        &format!("https://proxyhost.test:{port}/file"),
        &part,
        10,
        &Policy::PublicHttps,
    );
    assert!(is_blocked(&r), "{r:?}");
    assert_eq!(proxy.requests().len(), 1);
}

#[test]
fn proxy_for_reports_the_redacted_proxy() {
    let client = Client::for_tests(
        NetConfig {
            proxy: ProxySetting::Url("http://user:SECRET-PW@proxy.test:3128".into()),
            ..config()
        },
        TestOptions {
            no_proxy: "internal.test".into(),
            ..TestOptions::default()
        },
    )
    .unwrap();
    let public = Policy::PublicHttps;
    let shown = client
        .proxy_for("https://huggingface.co/x", &public)
        .unwrap();
    assert!(shown.contains("proxy.test:3128"), "{shown}");
    assert!(!shown.contains("SECRET"), "{shown}");
    assert_eq!(client.proxy_for("https://a.internal.test/x", &public), None);
    assert_eq!(
        local_client().proxy_for("https://huggingface.co/x", &public),
        None
    );
    // ConfiguredEndpoint：loopback、localhost 与私网字面 IP 直接连接，其余按代理规则
    let endpoint = |u: &str| Policy::ConfiguredEndpoint {
        origin: Origin::parse(u).unwrap(),
    };
    for u in [
        "http://127.0.0.1:11434/v1",
        "http://localhost:11434/v1",
        "http://192.168.1.5:8080/v1",
        "http://[fd00::5]:8080/v1",
    ] {
        assert_eq!(client.proxy_for(u, &endpoint(u)), None, "{u}");
    }
    for u in ["https://api.example.com/v1", "http://llm.lan:8080/v1"] {
        assert!(client.proxy_for(u, &endpoint(u)).is_some(), "{u}");
    }
    let u = "http://llm.internal.test:8080/v1";
    assert_eq!(client.proxy_for(u, &endpoint(u)), None);
    assert!(!format!("{client:?}").contains("SECRET"));
}

// ---- 脱敏 ----

#[derive(Clone, Default)]
struct Captured(Arc<Mutex<Vec<u8>>>);

impl Captured {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).into_owned()
    }
}

/// 整个测试进程的日志：全局订阅者，DEBUG 级别，也收下依赖经 `log` 记录的日志。用全局订阅者而不是
/// `with_default`：后者在并行的测试中可能因为调用点的 interest 缓存而漏记。所有测试的日志都在这里，
/// 检查「不含 SECRET」时也一并检查了其它测试的日志。
fn captured_logs() -> &'static Captured {
    static LOGS: std::sync::OnceLock<Captured> = std::sync::OnceLock::new();
    LOGS.get_or_init(|| {
        let captured = Captured::default();
        let writer = captured.clone();
        tracing_subscriber::fmt()
            .with_max_level(tracing::Level::DEBUG)
            .with_ansi(false)
            .with_writer(move || writer.clone())
            .init();
        captured
    })
}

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
fn errors_and_logs_do_not_leak_credentials_or_queries() {
    let server = TestServer::start();
    server.route(
        "/start",
        Route::Redirect("/redacted-target?sig=SECRET-SIG".into()),
    );
    server.route("/redacted-target", Route::Status(404));
    let closed_port = {
        let l = TcpListener::bind("127.0.0.1:0").unwrap();
        l.local_addr().unwrap().port()
    };
    let logs = captured_logs();
    let client = local_client();
    let dir = tempfile::tempdir().unwrap();
    let part = part_in(&dir);
    let status = get(
        &client,
        &format!(
            "http://user:SECRET-PW@127.0.0.1:{}/start?token=SECRET-TOKEN#SECRET-FRAG",
            server.port()
        ),
        &part,
        10,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    let connect = get(
        &client,
        &format!("http://user:SECRET-PW@127.0.0.1:{closed_port}/x?token=SECRET-TOKEN"),
        &part,
        10,
        &Policy::PublicHttps,
    )
    .unwrap_err();
    assert!(
        matches!(&status, NetError::Status { status: 404, url } if url.ends_with("/redacted-target")),
        "{status}"
    );
    assert!(matches!(connect, NetError::Connect(_)), "{connect}");
    let logs = logs.text();
    assert!(logs.contains("/redacted-target"), "{logs}");
    for text in [
        status.to_string(),
        format!("{status:?}"),
        connect.to_string(),
        logs,
    ] {
        assert!(!text.contains("SECRET"), "{text}");
    }
    assert_eq!(
        server
            .requests()
            .iter()
            .map(|r| r.path.as_str())
            .collect::<Vec<_>>(),
        ["/start", "/redacted-target"]
    );
}

#[test]
fn url_redaction() {
    assert_eq!(
        redact_url("https://user:pw@host.test:8443/a/b?sig=x&e=1#frag"),
        "https://host.test:8443/a/b"
    );
    assert_eq!(redact_url("https://host.test/a"), "https://host.test/a");
    assert_eq!(redact_url("not a url"), "<invalid URL>");
}

#[test]
fn https_base_validation() {
    assert_eq!(
        validate_https_base("https://www.nuget.org/api/v2/").unwrap(),
        "https://www.nuget.org/api/v2"
    );
    assert_eq!(
        validate_https_base(" https://hf-mirror.com ").unwrap(),
        "https://hf-mirror.com"
    );
    for bad in [
        "http://hf-mirror.com",
        "https://user:SECRET@hf-mirror.com",
        "https://hf-mirror.com/?a=1",
        "https://hf-mirror.com/#x",
        "hf-mirror.com",
        "",
        // 与下载时的 PublicHttps 一致：字面 IP 与 localhost 一定会被拦截
        "https://127.0.0.1:8443",
        "https://10.0.0.5/nuget",
        "https://8.8.8.8",
        "https://[::1]/",
        "https://localhost/",
        "https://mirror.localhost/",
    ] {
        let err = validate_https_base(bad).unwrap_err();
        assert!(!err.contains("SECRET"), "{err}");
    }
    assert!(
        validate_https_base("https://10.0.0.5/nuget")
            .unwrap_err()
            .contains("proxy")
    );
}

#[test]
fn endpoint_base_validation() {
    for (raw, want) in [
        ("http://127.0.0.1:11434/v1/", "http://127.0.0.1:11434/v1"),
        ("http://localhost:8080", "http://localhost:8080"),
        ("https://api.example.com/v1", "https://api.example.com/v1"),
        ("http://192.168.1.5:8000/", "http://192.168.1.5:8000"),
    ] {
        assert_eq!(validate_endpoint_base(raw).as_deref(), Ok(want), "{raw}");
    }
    for bad in [
        "ftp://example.com",
        "http://user:SECRET@example.com",
        "http://example.com/v1?key=SECRET",
        "http://example.com/#SECRET",
        "http://169.254.169.254/latest",
        "http://[fe80::1]:8080/",
        "http://0.0.0.0:8080/",
        "http://224.0.0.1/",
        "example.com",
    ] {
        let err = validate_endpoint_base(bad).unwrap_err();
        assert!(!err.contains("SECRET"), "{err}");
    }
}

#[test]
fn proxy_setting_parsing() {
    assert_eq!(ProxySetting::parse(None), Ok(ProxySetting::System));
    assert_eq!(
        ProxySetting::parse(Some("none")),
        Ok(ProxySetting::Disabled)
    );
    assert_eq!(
        ProxySetting::parse(Some(" NONE ")),
        Ok(ProxySetting::Disabled)
    );
    assert_eq!(
        ProxySetting::parse(Some("http://proxy.corp:3128")),
        Ok(ProxySetting::Url("http://proxy.corp:3128".into()))
    );
    assert_eq!(
        ProxySetting::parse(Some("https://u:p@proxy.corp:8443/")),
        Ok(ProxySetting::Url("https://u:p@proxy.corp:8443/".into()))
    );
    for ok in ["socks5://proxy.corp:1080", "socks5h://u:p@127.0.0.1:7890"] {
        assert_eq!(
            ProxySetting::parse(Some(ok)),
            Ok(ProxySetting::Url(ok.into()))
        );
    }
    for bad in [
        "",
        "socks4://proxy.corp:1080",
        "proxy.corp:3128",
        "http://proxy.corp:3128/path",
        "http://u:SECRET@proxy.corp:3128/?x=1",
        "http://",
    ] {
        let err = ProxySetting::parse(Some(bad)).unwrap_err();
        assert!(!err.contains("SECRET"), "{err}");
    }
    let debug = format!(
        "{:?}",
        ProxySetting::Url("http://u:SECRET@proxy.corp:3128".into())
    );
    assert!(!debug.contains("SECRET"), "{debug}");
}

#[test]
fn content_mismatch_classification() {
    assert!(NetError::TooLarge { limit: 1 }.is_content_mismatch());
    assert!(
        NetError::Length {
            expected: 2,
            actual: 1
        }
        .is_content_mismatch()
    );
    for e in [
        NetError::Blocked("x".into()),
        NetError::Connect("x".into()),
        NetError::Tls {
            certificate: true,
            message: "x".into(),
        },
        NetError::Timeout {
            phase: TimeoutPhase::Idle,
            url: "https://a.test/".into(),
        },
        NetError::Status {
            status: 500,
            url: "https://a.test/".into(),
        },
        NetError::Cancelled,
        NetError::Io("x".into()),
        NetError::Config("x".into()),
    ] {
        assert!(!e.is_content_mismatch(), "{e}");
    }
}
