//! 集成测试公共部分：启动真实服务（随机端口、临时数据目录）、按契约校验响应、生成样例图片。

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use descrit_runtime::{MlSettings, SchedulerConfig};
use descrit_server::{ModelsOverride, RunningServer, Settings, start};
use image::{ImageEncoder, Rgb, RgbImage, Rgba, RgbaImage};
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

pub const TOKEN: &str = "test-token-0123456789abcdef0123456789";

// ---------- 契约 ----------

/// 契约文档（YAML 转为 JSON）与按 schema 缓存的校验器。
pub struct Contract {
    doc: Value,
    validators: Mutex<HashMap<String, Arc<jsonschema::Validator>>>,
}

pub fn contract() -> &'static Contract {
    static CONTRACT: OnceLock<Contract> = OnceLock::new();
    CONTRACT.get_or_init(|| {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../contracts/openapi.yaml");
        let text = std::fs::read_to_string(&path).expect("read contracts/openapi.yaml");
        let doc: Value = serde_yaml_ng::from_str(&text).expect("parse openapi.yaml");
        Contract {
            doc,
            validators: Mutex::new(HashMap::new()),
        }
    })
}

/// 契约文档（JSON 形式）。
pub fn contract_doc() -> &'static Value {
    &contract().doc
}

impl Contract {
    /// 以契约中的某个 schema 为根，components 一并带上，使 `#/components/...` 引用可以解析。
    fn validator(&self, key: &str, schema: &Value) -> Arc<jsonschema::Validator> {
        let mut cache = self.validators.lock().unwrap();
        if let Some(v) = cache.get(key) {
            return v.clone();
        }
        let mut root = schema.clone();
        let obj = root.as_object_mut().expect("schema object");
        obj.insert(
            "$schema".into(),
            json!("https://json-schema.org/draft/2020-12/schema"),
        );
        obj.insert("components".into(), self.doc["components"].clone());
        let v = Arc::new(
            jsonschema::options()
                .with_draft(jsonschema::Draft::Draft202012)
                .should_validate_formats(true)
                .build(&root)
                .unwrap_or_else(|e| panic!("build validator for {key}: {e}")),
        );
        cache.insert(key.to_string(), v.clone());
        v
    }

    fn assert_valid(&self, key: &str, schema: &Value, body: &Value) {
        let v = self.validator(key, schema);
        let errors: Vec<String> = v
            .iter_errors(body)
            .map(|e| format!("{} at {}", e, e.instance_path()))
            .collect();
        assert!(
            errors.is_empty(),
            "{key}: response does not match contract:\n{}\nbody: {body:#}",
            errors.join("\n")
        );
    }

    /// 按 components/schemas 中的名字校验。
    pub fn check_schema(&self, name: &str, body: &Value) {
        let schema = json!({ "$ref": format!("#/components/schemas/{name}") });
        self.assert_valid(&format!("schema:{name}"), &schema, body);
    }

    /// 按接口声明校验：状态码必须在该接口的 responses 中，JSON 响应体必须符合声明的 schema。
    pub fn check_response(
        &self,
        method: &Method,
        template: &str,
        status: StatusCode,
        body: Option<&Value>,
    ) {
        let op = &self.doc["paths"][template][method.as_str().to_lowercase()];
        assert!(
            op.is_object(),
            "operation {method} {template} not in contract"
        );
        let mut resp = op["responses"][status.as_str()].clone();
        assert!(
            !resp.is_null(),
            "{method} {template}: status {status} not declared in contract"
        );
        record_coverage(method, template, status);
        if let Some(r) = resp.get("$ref").and_then(Value::as_str) {
            let name = r.rsplit('/').next().unwrap();
            resp = self.doc["components"]["responses"][name].clone();
        }
        match (resp["content"]["application/json"].get("schema"), body) {
            (Some(schema), Some(body)) => {
                self.assert_valid(&format!("{method} {template} {status}"), schema, body);
            }
            (Some(_), None) => panic!("{method} {template} {status}: expected JSON body"),
            (None, Some(body)) => {
                panic!("{method} {template} {status}: unexpected JSON body {body}")
            }
            (None, None) => {}
        }
    }
}

/// 设置 `DESCRIT_CONTRACT_COVERAGE=<文件>` 时，把校验过的「方法 路径 状态码」逐行追加到该文件，
/// 用于核对每个接口的成功与错误响应都被覆盖。
pub fn record_coverage(method: &Method, template: &str, status: StatusCode) {
    use std::io::Write;
    let Some(path) = std::env::var_os("DESCRIT_CONTRACT_COVERAGE") else {
        return;
    };
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .unwrap();
    // 一次 write 写完整行：并行的测试同时追加时不会交错
    let line = format!("{method} {template} {}\n", status.as_u16());
    f.write_all(line.as_bytes()).unwrap();
}

/// 测试用的 HTTP 客户端（只连本机的 http）。工作区的 reqwest 与 descrit-net 的是同一个 crate，特性合并后带上了
/// 不含加密后端的 rustls，`reqwest::Client::new()` 会 panic；改用 descrit-net 预先配置好 ring 的构造器，
/// 不改进程全局的默认加密后端。
pub fn http_client() -> reqwest::Client {
    descrit_net::testing::reqwest_client_builder()
        .no_proxy()
        .build()
        .expect("build the test HTTP client")
}

// ---------- 服务 ----------

pub struct TestServer {
    pub server: Option<RunningServer>,
    pub base: String,
    pub data_dir: PathBuf,
    pub import_root: PathBuf,
    /// 配置的导出根目录（`<data>/exports` 之外的另一个）
    pub export_root: PathBuf,
    /// 导入根目录之外的目录（同一个临时目录下）
    pub outside: PathBuf,
    pub client: reqwest::Client,
    settings: Settings,
    jobs: SchedulerConfig,
    _dir: tempfile::TempDir,
}

pub struct Options {
    pub max_upload_batch_bytes: u64,
    pub web_dir: Option<PathBuf>,
    pub data_dir: Option<PathBuf>,
    pub progress_interval: Duration,
    /// cpu 类任务的并发上限（默认按核数）
    pub cpu_slots: Option<usize>,
    /// 关闭时等待任务停下的最长时间（默认同 SchedulerConfig）
    pub shutdown_timeout: Option<Duration>,
    /// 替换推理端口（假模型，不需要 ONNX Runtime）；None 时使用真实的 descrit-ml
    pub models: Option<Arc<dyn descrit_runtime::Models>>,
    /// 推理设置（模型目录、运行库路径等）
    pub ml: MlSettings,
    /// 出站网络与自动获取的来源（默认只有官方来源、系统代理）
    pub fetch: descrit_runtime::FetchSettings,
    pub session_idle: Duration,
    pub session_sweep: Duration,
    /// 同一任务两次带 ID 列表的事件的最小间隔（默认 1 秒）
    pub batch_interval: Option<Duration>,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_upload_batch_bytes: 1024 * 1024,
            web_dir: None,
            data_dir: None,
            progress_interval: Duration::from_millis(50),
            cpu_slots: None,
            shutdown_timeout: None,
            models: None,
            ml: MlSettings::default(),
            fetch: descrit_runtime::FetchSettings::default(),
            session_idle: Duration::from_secs(720 * 60),
            session_sweep: Duration::from_secs(60),
            batch_interval: None,
        }
    }
}

impl TestServer {
    pub async fn start() -> Self {
        Self::start_with(Options::default()).await
    }

    pub async fn start_with(opts: Options) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let data_dir = opts.data_dir.unwrap_or_else(|| dir.path().join("data"));
        let import_root = dir.path().join("imports");
        std::fs::create_dir_all(&import_root).unwrap();
        let export_root = dir.path().join("exports-extra");
        std::fs::create_dir_all(&export_root).unwrap();
        let settings = Settings {
            data_dir: data_dir.clone(),
            bind: "127.0.0.1:0".parse().unwrap(),
            token: TOKEN.into(),
            import_roots: vec![import_root.clone()],
            export_roots: vec![export_root.clone()],
            allowed_hosts: vec!["descrit.test".into()],
            web_dir: opts.web_dir,
            max_upload_batch_bytes: opts.max_upload_batch_bytes,
            session_idle: opts.session_idle,
            session_sweep: opts.session_sweep,
            ml: opts.ml,
            fetch: opts.fetch,
            models: opts.models.map(ModelsOverride),
            secret_key: Default::default(),
        };
        let defaults = SchedulerConfig::default();
        let jobs = SchedulerConfig {
            progress_interval: opts.progress_interval,
            cpu_slots: opts.cpu_slots.unwrap_or(defaults.cpu_slots),
            shutdown_timeout: opts.shutdown_timeout.unwrap_or(defaults.shutdown_timeout),
            batch_interval: opts.batch_interval.unwrap_or(defaults.batch_interval),
            ..defaults
        };
        let outside = dir.path().join("outside");
        std::fs::create_dir_all(&outside).unwrap();
        let mut s = Self {
            server: None,
            base: String::new(),
            data_dir,
            // 与服务端相同的规范化方式（Windows 上不带 verbatim 前缀）
            import_root: dunce::canonicalize(&import_root).unwrap(),
            export_root: dunce::canonicalize(&export_root).unwrap(),
            outside: dunce::canonicalize(&outside).unwrap(),
            client: http_client(),
            settings,
            jobs,
            _dir: dir,
        };
        s.launch().await;
        s
    }

    async fn launch(&mut self) {
        // 重启时：HTTP 的优雅关闭不等待已升级的 WebSocket 任务，客户端刚断开的连接在服务端可能还要片刻才结束，
        // 期间它仍持有存储（数据目录锁）。只在这种情况下稍等重试
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        let server = loop {
            let listener = tokio::net::TcpListener::bind(self.settings.bind)
                .await
                .unwrap();
            match start(self.settings.clone(), listener, self.jobs.clone()).await {
                Ok(server) => break server,
                Err(e)
                    if e.to_string().contains("in use")
                        && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
                Err(e) => panic!("{e}"),
            }
        };
        self.base = format!("http://{}", server.addr());
        self.server = Some(server);
    }

    pub async fn stop(&mut self) {
        if let Some(s) = self.server.take() {
            s.shutdown().await;
        }
    }

    /// 之后（重新）启动时 cpu 类任务的并发上限；0 表示 cpu 类任务一直排队（用于确定性地让任务停在 queued）。
    pub fn set_cpu_slots(&mut self, slots: usize) {
        self.jobs.cpu_slots = slots;
    }

    /// 默认的 cpu 类任务并发上限。
    pub fn default_cpu_slots() -> usize {
        SchedulerConfig::default().cpu_slots
    }

    /// 停止后用同一数据目录重新启动（新端口）。`between` 在两者之间执行，此时没有进程占用数据目录。
    pub async fn restart_with(&mut self, between: impl FnOnce(&Path)) {
        self.stop().await;
        between(&self.data_dir);
        self.launch().await;
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base)
    }

    /// 服务自身的来源（`http://127.0.0.1:<port>`）。
    pub fn origin(&self) -> String {
        self.base.clone()
    }

    /// 同一主机、不同端口的来源（同一台机器上的其它网页）。
    pub fn other_port_origin(&self) -> String {
        let port: u16 = self.base.rsplit(':').next().unwrap().parse().unwrap();
        format!("http://127.0.0.1:{}", port.wrapping_add(1).max(1))
    }

    /// 带 Bearer token 的请求。
    pub fn req(&self, method: Method, path: &str) -> reqwest::RequestBuilder {
        self.client
            .request(method, self.url(path))
            .bearer_auth(TOKEN)
    }

    /// 发送请求，按契约校验响应，返回状态码与 JSON 响应体（无内容时为 Null）。
    pub async fn send(&self, template: &str, rb: reqwest::RequestBuilder) -> (StatusCode, Value) {
        let req = rb.build().unwrap();
        let method = req.method().clone();
        let res = self.client.execute(req).await.unwrap();
        let status = res.status();
        let is_json = res
            .headers()
            .get("content-type")
            .is_some_and(|v| v.to_str().unwrap().starts_with("application/json"));
        let bytes = res.bytes().await.unwrap();
        let body = if is_json {
            Some(serde_json::from_slice::<Value>(&bytes).unwrap())
        } else {
            None
        };
        if body.is_none() {
            assert!(
                bytes.is_empty() || !template.starts_with("/api"),
                "{method} {template}: non-JSON body"
            );
        }
        contract().check_response(&method, template, status, body.as_ref());
        (status, body.unwrap_or(Value::Null))
    }

    pub async fn json(
        &self,
        method: Method,
        template: &str,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut rb = self.req(method, path);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        self.send(template, rb).await
    }

    pub async fn get(&self, template: &str, path: &str) -> (StatusCode, Value) {
        self.json(Method::GET, template, path, None).await
    }

    pub async fn post(&self, template: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.json(Method::POST, template, path, Some(body)).await
    }

    /// 等待任务结束（done / failed / cancelled），返回最后的 Job。
    pub async fn wait_job(&self, job_id: &str) -> Value {
        for _ in 0..600 {
            let (status, job) = self
                .get("/api/jobs/{job_id}", &format!("/api/jobs/{job_id}"))
                .await;
            assert_eq!(status, StatusCode::OK);
            if matches!(
                job["status"].as_str(),
                Some("done" | "failed" | "cancelled")
            ) {
                return job;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("job {job_id} did not finish");
    }

    /// 从导入根目录导入并等待完成。
    pub async fn import_dir(&self, dir: &Path) -> Value {
        let (status, job) = self
            .post(
                "/api/imports/paths",
                "/api/imports/paths",
                json!({"paths": [dir.to_str().unwrap()]}),
            )
            .await;
        assert_eq!(status, StatusCode::ACCEPTED, "{job}");
        self.wait_job(job["job_id"].as_str().unwrap()).await
    }

    /// 全部 active 资源。
    pub async fn assets(&self, filter: Value) -> Vec<Value> {
        let (status, page) = self
            .post(
                "/api/assets/query",
                "/api/assets/query",
                json!({"filter": filter, "limit": 500}),
            )
            .await;
        assert_eq!(status, StatusCode::OK, "{page}");
        page["items"].as_array().unwrap().clone()
    }

    /// 轮询任务直到满足条件（间隔 2ms，最多 30 秒），返回当时的 Job。
    pub async fn poll_job(&self, job_id: &str, until: impl Fn(&Value) -> bool) -> Value {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        loop {
            let (status, job) = self
                .get("/api/jobs/{job_id}", &format!("/api/jobs/{job_id}"))
                .await;
            assert_eq!(status, StatusCode::OK);
            if until(&job) {
                return job;
            }
            assert!(
                tokio::time::Instant::now() < deadline,
                "job {job_id} never reached the expected state: {job}"
            );
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// 用 token 换取会话，返回 `descrit_session=...`（用作 Cookie 请求头）。
    pub async fn login(&self) -> String {
        let res = self
            .client
            .post(self.url("/api/session"))
            .json(&json!({"token": TOKEN}))
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::NO_CONTENT);
        let cookie = res.headers()["set-cookie"].to_str().unwrap();
        cookie.split(';').next().unwrap().to_string()
    }

    /// 以会话 cookie 连接 `/api/events`。
    pub async fn events(&self, cookie: Option<&str>) -> Result<Events, StatusCode> {
        self.events_with_origin(cookie, None).await
    }

    /// 握手时带上 `Origin`（浏览器会带）。握手的响应同样按契约校验。
    pub async fn events_with_origin(
        &self,
        cookie: Option<&str>,
        origin: Option<&str>,
    ) -> Result<Events, StatusCode> {
        use tokio_tungstenite::tungstenite::client::IntoClientRequest;
        let url = format!("{}/api/events", self.base.replacen("http", "ws", 1));
        let mut req = url.into_client_request().unwrap();
        if let Some(c) = cookie {
            req.headers_mut().insert("cookie", c.parse().unwrap());
        }
        if let Some(o) = origin {
            req.headers_mut().insert("origin", o.parse().unwrap());
        }
        match tokio_tungstenite::connect_async(req).await {
            Ok((ws, res)) => {
                contract().check_response(&Method::GET, "/api/events", res.status(), None);
                Ok(Events(ws))
            }
            Err(tokio_tungstenite::tungstenite::Error::Http(res)) => {
                let body = res
                    .body()
                    .as_deref()
                    .map(|b| serde_json::from_slice(b).unwrap());
                contract().check_response(&Method::GET, "/api/events", res.status(), body.as_ref());
                Err(res.status())
            }
            Err(e) => panic!("websocket connect failed: {e}"),
        }
    }
}

/// `/api/events` 的客户端：每条消息按契约 `Event` 校验。
pub struct Events(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
);

impl Events {
    /// 下一条事件；`within` 内没有事件时返回 None。
    pub async fn next(&mut self, within: Duration) -> Option<Value> {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        loop {
            let msg = match tokio::time::timeout(within, self.0.next()).await {
                Err(_) => return None,
                Ok(None) => panic!("event stream closed"),
                Ok(Some(msg)) => msg.expect("websocket error"),
            };
            match msg {
                Message::Text(text) => {
                    let event: Value = serde_json::from_str(text.as_str()).unwrap();
                    contract().check_schema("Event", &event);
                    return Some(event);
                }
                Message::Ping(_) | Message::Pong(_) => {}
                other => panic!("unexpected websocket message {other:?}"),
            }
        }
    }

    /// 收集事件直到 `done` 返回 true（最多 30 秒），返回收到的全部事件。
    pub async fn collect_until(&mut self, done: impl Fn(&[Value]) -> bool) -> Vec<Value> {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
        let mut seen = Vec::new();
        while !done(&seen) {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match self.next(left).await {
                Some(e) => seen.push(e),
                None => panic!("timed out waiting for events; received: {seen:#?}"),
            }
        }
        seen
    }

    /// 服务端在 `within` 内关闭了连接（期间收到的事件忽略）。
    pub async fn closed_within(&mut self, within: Duration) -> bool {
        use futures_util::StreamExt;
        use tokio_tungstenite::tungstenite::Message;
        let deadline = tokio::time::Instant::now() + within;
        loop {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, self.0.next()).await {
                Err(_) => return false,
                Ok(None) | Ok(Some(Err(_))) | Ok(Some(Ok(Message::Close(_)))) => return true,
                Ok(Some(Ok(_))) => {}
            }
        }
    }

    /// 没有更多事件（`within` 内）。
    pub async fn assert_quiet(&mut self, within: Duration) {
        if let Some(e) = self.next(within).await {
            panic!("unexpected event {e}");
        }
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        assert!(
            self.server.is_none() || std::thread::panicking(),
            "call TestServer::stop() before the end of the test"
        );
    }
}

// ---------- 文件系统 ----------

/// 用命名管道让导入任务确定地停在某一项上：任务打开管道时阻塞，直到 `release` 写入内容。
///
/// 管道先建在隐藏路径（扫描时跳过），扫描完成后用 `arm` 原子替换目标文件。
/// 测试失败时 Drop 会写入空内容放行，避免阻塞的线程让测试运行时无法退出。
#[cfg(unix)]
pub struct Blocker {
    fifo: PathBuf,
    target: PathBuf,
    released: bool,
}

#[cfg(unix)]
impl Blocker {
    pub fn new(target: &Path) -> Self {
        let fifo = target.with_file_name(".blocker");
        let status = std::process::Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .unwrap();
        assert!(status.success(), "mkfifo {}", fifo.display());
        Self {
            fifo,
            target: target.to_path_buf(),
            released: false,
        }
    }

    /// 用管道替换目标文件。
    pub fn arm(&self) {
        std::fs::rename(&self.fifo, &self.target).unwrap();
    }

    /// 测试自己打开过写端（已经放行），Drop 时不再写入。
    pub fn defuse(mut self) {
        self.released = true;
    }

    /// 写入内容：阻塞在管道上的任务读到这些字节后继续。没有任务在读时，最多等 10 秒后失败
    /// （写入在独立线程中进行，不会让测试运行时无法退出）。
    pub async fn release(mut self, bytes: Vec<u8>) {
        self.released = true;
        let target = self.target.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        std::thread::spawn(move || {
            let _ = tx.send(std::fs::write(target, bytes));
        });
        match tokio::time::timeout(Duration::from_secs(10), rx).await {
            Ok(Ok(written)) => written.unwrap(),
            _ => panic!("nothing is reading the pipe {}", self.target.display()),
        }
    }
}

#[cfg(unix)]
impl Drop for Blocker {
    fn drop(&mut self) {
        if !self.released {
            let target = self.target.clone();
            std::thread::spawn(move || std::fs::write(target, b""));
        }
    }
}

/// 创建符号链接（文件或目录）。Windows 上需要开发者模式或管理员权限，失败时打印原因并返回 false，
/// 调用方据此跳过测试；设置 `DESCRIT_REQUIRE_SYMLINKS=1` 时（例如 CI）失败而不是跳过。
pub fn try_symlink(target: &Path, link: &Path) -> bool {
    std::fs::create_dir_all(link.parent().unwrap()).unwrap();
    #[cfg(unix)]
    let made = std::os::unix::fs::symlink(target, link);
    #[cfg(windows)]
    let made = if target.is_dir() {
        std::os::windows::fs::symlink_dir(target, link)
    } else {
        std::os::windows::fs::symlink_file(target, link)
    };
    match made {
        Ok(()) => true,
        Err(e) => {
            let required = std::env::var_os("DESCRIT_REQUIRE_SYMLINKS").is_some_and(|v| v == "1");
            assert!(
                !required,
                "DESCRIT_REQUIRE_SYMLINKS=1 but cannot create symlink {}: {e}",
                link.display()
            );
            eprintln!("skipping: cannot create symlink {}: {e}", link.display());
            false
        }
    }
}

/// 把 `path` 替换为指向 `target` 的符号链接（文件原子替换；目录先移到一旁）。
#[cfg(unix)]
pub fn swap_for_symlink(path: &Path, target: &Path) {
    let name = path.file_name().unwrap().to_string_lossy().into_owned();
    if path.is_dir() {
        std::fs::rename(path, path.with_file_name(format!(".old-{name}"))).unwrap();
        std::os::unix::fs::symlink(target, path).unwrap();
        return;
    }
    let tmp = path.with_file_name(format!(".swap-{name}"));
    std::os::unix::fs::symlink(target, &tmp).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

// ---------- 样例图片（程序生成） ----------

pub fn png(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let img = RgbaImage::from_fn(width, height, |x, y| {
        Rgba([seed, (x % 256) as u8, (y % 256) as u8, 255])
    });
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(img.as_raw(), width, height, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

/// 64×48 的纯色 PNG（mock 按图像左上角的颜色选择回复的场景）。
pub fn solid_png(rgb: [u8; 3]) -> Vec<u8> {
    let img = RgbaImage::from_pixel(64, 48, Rgba([rgb[0], rgb[1], rgb[2], 255]));
    let mut out = Vec::new();
    image::codecs::png::PngEncoder::new(&mut out)
        .write_image(img.as_raw(), 64, 48, image::ExtendedColorType::Rgba8)
        .unwrap();
    out
}

/// 只含 Orientation 一项的 TIFF（大端），作为 JPEG 的 EXIF 数据。
fn exif_orientation(orientation: u16) -> Vec<u8> {
    let mut t = b"MM\x00\x2a\x00\x00\x00\x08".to_vec();
    t.extend_from_slice(&1u16.to_be_bytes());
    t.extend_from_slice(&0x0112u16.to_be_bytes());
    t.extend_from_slice(&3u16.to_be_bytes());
    t.extend_from_slice(&1u32.to_be_bytes());
    t.extend_from_slice(&orientation.to_be_bytes());
    t.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
    t
}

pub fn jpeg(width: u32, height: u32, seed: u8, orientation: Option<u16>) -> Vec<u8> {
    let img = RgbImage::from_fn(width, height, |x, y| {
        Rgb([seed, (x % 256) as u8, (y % 256) as u8])
    });
    let mut out = Vec::new();
    let mut enc = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 90);
    if let Some(o) = orientation {
        enc.set_exif_metadata(exif_orientation(o)).unwrap();
    }
    enc.write_image(img.as_raw(), width, height, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

/// 只有文件头的 PNG（IHDR + 空 IDAT + IEND）：宽高可以任意大，文件很小。
pub fn png_header(width: u32, height: u32) -> Vec<u8> {
    fn crc32(bytes: &[u8]) -> u32 {
        let mut crc = !0u32;
        for &b in bytes {
            crc ^= u32::from(b);
            for _ in 0..8 {
                crc = if crc & 1 == 1 {
                    (crc >> 1) ^ 0xEDB8_8320
                } else {
                    crc >> 1
                };
            }
        }
        !crc
    }
    let mut ihdr = width.to_be_bytes().to_vec();
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    for (kind, data) in [(&b"IHDR"[..], &ihdr[..]), (b"IDAT", &[]), (b"IEND", &[])] {
        let mut chunk = kind.to_vec();
        chunk.extend_from_slice(data);
        out.extend_from_slice(&(data.len() as u32).to_be_bytes());
        out.extend_from_slice(&chunk);
        out.extend_from_slice(&crc32(&chunk).to_be_bytes());
    }
    out
}

pub fn webp(width: u32, height: u32, seed: u8) -> Vec<u8> {
    let img = RgbImage::from_fn(width, height, |x, y| {
        Rgb([(x % 256) as u8, seed, (y % 256) as u8])
    });
    let mut out = Cursor::new(Vec::new());
    image::codecs::webp::WebPEncoder::new_lossless(&mut out)
        .write_image(img.as_raw(), width, height, image::ExtendedColorType::Rgb8)
        .unwrap();
    out.into_inner()
}

pub fn write(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// 一个 multipart 上传表单。
pub fn form(files: &[(&str, Vec<u8>)]) -> reqwest::multipart::Form {
    files
        .iter()
        .fold(reqwest::multipart::Form::new(), |f, (name, bytes)| {
            f.part(
                "file",
                reqwest::multipart::Part::bytes(bytes.clone()).file_name(name.to_string()),
            )
        })
}

/// 由触发器维护的计数与逐行计算的结果一致（服务停止后直接读数据库）：统计表 `library_counts`、
/// `baselines.pending_proposals` 与 `open_issues`、`issue_counts`、`terms.usage_count`、参考词库的词条数与
/// 顺序、等价组的成员数、抽检批次的计数列；每个资源恰好一行基准；没有不被引用的 blob；问题与批次的不变量。
pub fn assert_counts_consistent(data_dir: &Path) {
    let db = rusqlite::Connection::open(data_dir.join("descrit.sqlite")).unwrap();
    type Group = (String, String, bool, bool, bool, i64);
    let rows = |sql: &str| -> Vec<Group> {
        let mut st = db.prepare(sql).unwrap();
        st.query_map([], |r| {
            Ok((
                r.get(0)?,
                r.get(1)?,
                r.get(2)?,
                r.get(3)?,
                r.get(4)?,
                r.get(5)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap()
    };
    let counted = rows(
        "SELECT status, review_state, protected, pending, issues, n FROM library_counts WHERE n <> 0
         ORDER BY 1, 2, 3, 4, 5",
    );
    let scanned = rows(
        "SELECT a.status, b.review_state, b.protected, b.pending_proposals > 0, b.open_issues > 0, COUNT(*)
         FROM assets a JOIN baselines b ON b.rid = a.rid GROUP BY 1, 2, 3, 4, 5 ORDER BY 1, 2, 3, 4, 5",
    );
    assert_eq!(counted, scanned, "library_counts");
    let assets: i64 = db
        .query_row("SELECT COUNT(*) FROM assets", [], |r| r.get(0))
        .unwrap();
    assert_eq!(
        counted.iter().map(|r| r.5).sum::<i64>(),
        assets,
        "每个资源恰好一行基准"
    );
    let count = |sql: &str| -> i64 { db.query_row(sql, [], |r| r.get(0)).unwrap() };
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM baselines b WHERE pending_proposals <>
             (SELECT COUNT(*) FROM proposals p WHERE p.asset_id = b.asset_id AND p.status = 'pending')"
        ),
        0,
        "baselines.pending_proposals"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM terms t WHERE usage_count <>
             (SELECT COUNT(*) FROM baseline_terms bt WHERE bt.term_id = t.term_id)"
        ),
        0,
        "terms.usage_count"
    );
    assert_eq!(
        count("SELECT COUNT(*) FROM proposals WHERE (status = 'pending') <> (open_entries > 0)"),
        0,
        "proposals.open_entries"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM baselines b WHERE open_issues <>
             (SELECT COUNT(*) FROM issues i WHERE i.kind = 'pending_proposals' AND i.status = 'open'
                AND i.subject = b.asset_id)"
        ),
        0,
        "baselines.open_issues"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM (
               SELECT kind, status, COUNT(*) AS n FROM issues GROUP BY 1, 2
               EXCEPT SELECT kind, status, n FROM issue_counts WHERE n <> 0)"
        ) + count(
            "SELECT COUNT(*) FROM (
               SELECT kind, status, n FROM issue_counts WHERE n <> 0
               EXCEPT SELECT kind, status, COUNT(*) FROM issues GROUP BY 1, 2)"
        ),
        0,
        "issue_counts"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM reference_vocabularies v WHERE term_count <>
             (SELECT COUNT(*) FROM reference_terms t WHERE t.vrid = v.vrid)"
        ),
        0,
        "reference_vocabularies.term_count"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM (SELECT priority, ROW_NUMBER() OVER (ORDER BY priority) - 1 AS i
             FROM reference_vocabularies) WHERE priority <> i"
        ),
        0,
        "参考词库的顺序为 0..n-1"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM equivalence_groups g
             WHERE (SELECT COUNT(*) FROM equivalence_members m WHERE m.group_id = g.group_id) < 2"
        ),
        0,
        "每个等价组至少 2 个成员"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM equivalence_members m
             JOIN reference_terms rt ON rt.reference_term_id = m.reference_term_id
             WHERE m.vrid IS NOT rt.vrid OR m.near_key IS NOT rt.near_key"
        ),
        0,
        "参考成员的 vrid 与 near_key 与参考词条相同"
    );
    // 问题的条件：current 问题 ⇔ 条件成立。每个写入路径都必须经过 issues::sync，漏掉时这里发现
    let pending_holds = "a.status = 'active' AND b.review_state IN ('verified', 'sampled')
                         AND b.pending_proposals > 0";
    assert_eq!(
        count(&format!(
            "SELECT COUNT(*) FROM assets a JOIN baselines b ON b.rid = a.rid WHERE {pending_holds}
               AND NOT EXISTS (SELECT 1 FROM issues i WHERE i.kind = 'pending_proposals'
                                 AND i.subject = a.asset_id AND i.current = 1)"
        )),
        0,
        "pending_proposals：条件成立的资源都有 current 问题"
    );
    assert_eq!(
        count(&format!(
            "SELECT COUNT(*) FROM issues i WHERE i.kind = 'pending_proposals' AND i.current = 1
               AND NOT EXISTS (SELECT 1 FROM assets a JOIN baselines b ON b.rid = a.rid
                                WHERE a.asset_id = i.subject AND {pending_holds})"
        )),
        0,
        "pending_proposals：current 问题的条件仍成立"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM issues i WHERE i.kind = 'pending_proposals'
               AND NOT EXISTS (SELECT 1 FROM assets a WHERE a.asset_id = i.subject)"
        ),
        0,
        "资源被清除时删除它的问题"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM terms t WHERE t.category = 'unknown' AND t.usage_count > 0
               AND NOT EXISTS (SELECT 1 FROM issues i WHERE i.kind = 'unknown_terms'
                                 AND i.subject = CAST(t.term_id AS TEXT) AND i.current = 1)"
        ),
        0,
        "unknown_terms：条件成立的词条都有 current 问题"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM issues i WHERE i.kind = 'unknown_terms' AND i.current = 1
               AND NOT EXISTS (SELECT 1 FROM terms t WHERE CAST(t.term_id AS TEXT) = i.subject
                                 AND t.category = 'unknown' AND t.usage_count > 0)"
        ),
        0,
        "unknown_terms：current 问题的条件仍成立"
    );
    // 实体
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM terms t JOIN entities e ON e.entity_id = t.entity_id
              WHERE t.category <> CASE e.kind WHEN 'object' THEN 'general' ELSE e.kind END"
        ),
        0,
        "身份词条的分类与实体的 kind 对应"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM entity_intrinsics x JOIN terms t ON t.term_id = x.term_id
              WHERE t.entity_id = x.entity_id"
        ),
        0,
        "固有属性不含本实体的身份词条"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM (SELECT entity_id FROM entity_intrinsics GROUP BY entity_id
                                   HAVING COUNT(*) > 500)"
        ),
        0,
        "固有属性至多 500 个"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM (SELECT m.group_id FROM equivalence_members m
                 JOIN terms t ON t.term_id = m.term_id WHERE t.entity_id IS NOT NULL
                GROUP BY m.group_id HAVING COUNT(DISTINCT t.entity_id) > 1)"
        ),
        0,
        "同一等价组中的资源库词条不关联到不同的实体"
    );
    // 抽检批次：计数列与成员行一致（启动检查同样核对），以及应用层维护的不变量
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM review_batches rb WHERE
               member_count <> (SELECT COUNT(*) FROM review_batch_members m WHERE m.batch_id = rb.batch_id)
            OR sampled_count <> (SELECT COUNT(*) FROM review_batch_members m
                                  WHERE m.batch_id = rb.batch_id AND m.sampled = 1)
            OR pending <> (SELECT COUNT(*) FROM review_batch_members m
                            WHERE m.batch_id = rb.batch_id AND m.verdict = 'pending')
            OR pass <> (SELECT COUNT(*) FROM review_batch_members m
                         WHERE m.batch_id = rb.batch_id AND m.verdict = 'pass')
            OR fixed <> (SELECT COUNT(*) FROM review_batch_members m
                          WHERE m.batch_id = rb.batch_id AND m.verdict = 'fixed')
            OR excluded <> (SELECT COUNT(*) FROM review_batch_members m
                             WHERE m.batch_id = rb.batch_id AND m.verdict = 'pending'
                               AND (m.purged = 1 OR NOT EXISTS (SELECT 1 FROM assets a
                                                WHERE a.asset_id = m.asset_id AND a.status = 'active')))
            OR promoted <> (SELECT COUNT(*) FROM review_batch_members m
                             WHERE m.batch_id = rb.batch_id AND m.promotion IN ('promoted', 'revoked'))
            OR skipped <> (SELECT COUNT(*) FROM review_batch_members m
                            WHERE m.batch_id = rb.batch_id AND m.promotion = 'skipped')
            OR revoked_count <> (SELECT COUNT(*) FROM review_batch_members m
                                  WHERE m.batch_id = rb.batch_id AND m.promotion = 'revoked')
            OR still_sampled <> (SELECT COUNT(*) FROM baselines b WHERE b.review_batch_id = rb.batch_id)
            OR defects <> (SELECT COUNT(*) FROM review_batch_members m
                            WHERE m.batch_id = rb.batch_id AND m.defect = 1)"
        ),
        0,
        "review_batches 的计数列"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM (SELECT m.asset_id FROM review_batch_members m
               JOIN review_batches rb ON rb.batch_id = m.batch_id WHERE rb.status = 'open' AND m.purged = 0
              GROUP BY m.asset_id HAVING COUNT(*) > 1)"
        ),
        0,
        "同一资源同时至多在一个 open 批次中（脱离的成员行不算）"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM review_batch_members m WHERE m.purged = 0
               AND NOT EXISTS (SELECT 1 FROM assets a WHERE a.asset_id = m.asset_id)"
        ),
        0,
        "资源被清除时它的成员行全部脱离"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM baselines b WHERE b.review_batch_id IS NOT NULL
               AND NOT EXISTS (SELECT 1 FROM review_batch_members m WHERE m.batch_id = b.review_batch_id
                                 AND m.asset_id = b.asset_id AND m.promotion = 'promoted' AND m.purged = 0)"
        ),
        0,
        "review_batch_id 指向使它升级（且未撤销）的批次中没有脱离的成员行"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM review_batch_members m JOIN review_batches rb ON rb.batch_id = m.batch_id
              WHERE (m.sampled = 1 AND (m.verdict IN ('pass', 'fixed')) <> (m.verdict_revision IS NOT NULL))
                 OR (m.promotion IS NOT NULL AND rb.status NOT IN ('passed', 'revoked'))
                 OR (m.promotion = 'revoked' AND rb.status <> 'revoked')
                 OR (m.defect = 1 AND m.promotion IS NULL)"
        ),
        0,
        "成员的结论修订、升级结果与缺陷只出现在相应的批次状态中"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM review_batches rb WHERE
               (rb.status = 'passed' AND rb.defects >= 3 AND rb.promoted > 0
                AND CAST(rb.defects AS REAL) / rb.promoted > rb.defect_threshold)
               <> EXISTS (SELECT 1 FROM issues i WHERE i.kind = 'batch_defects' AND i.subject = rb.batch_id
                            AND i.current = 1)"
        ),
        0,
        "batch_defects：current 问题 ⇔ 条件成立"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM review_batches rb WHERE (rb.status = 'failed')
               <> EXISTS (SELECT 1 FROM issues i WHERE i.kind = 'batch_failed' AND i.subject = rb.batch_id)"
        ),
        0,
        "以 failed 决定的批次（且只有它们）开过 batch_failed"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM review_batches rb WHERE rb.status = 'open'
               AND (rb.decided_at IS NOT NULL OR rb.closed_at IS NOT NULL OR rb.job_id IS NOT NULL)"
        ) + count(
            "SELECT COUNT(*) FROM review_batches rb WHERE rb.status IN ('passed', 'failed', 'revoked')
               AND rb.decided_at IS NULL"
        ) + count(
            "SELECT COUNT(*) FROM review_batches rb WHERE (rb.status IN ('cancelled', 'revoked'))
               <> (rb.closed_at IS NOT NULL)"
        ),
        0,
        "批次的时间与状态"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM review_batches rb
              WHERE (rb.decided_at IS NULL) <> (rb.decided_excluded IS NULL)
                 OR rb.decided_excluded > rb.pending
                 OR (rb.decided_excluded IS NOT NULL AND rb.status NOT IN ('passed', 'failed', 'revoked'))"
        ),
        0,
        "决定时冻结的 excluded 只在已决定的批次上、且不超过 pending"
    );
    // 参考词条的三元组索引（由存储层维护的外部内容表）与词条行一致
    db.execute_batch(
        "INSERT INTO reference_terms_fts (reference_terms_fts, rank) VALUES ('integrity-check', 1)",
    )
    .expect("reference_terms_fts integrity-check");
    // revision 0 的空文档在第一次提交时回收，清空回收站时删除被清除资源的文档；删除构建、目标与数据集、丢弃修补时
    // 回收它们引用的文档与修补文本：没有孤立的 blob
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM blobs WHERE hash NOT IN (SELECT content_hash FROM baselines)
               AND hash NOT IN (SELECT content_hash FROM baseline_revisions)
               AND hash NOT IN (SELECT content_hash FROM snapshot_entries)
               AND hash NOT IN (SELECT content_hash FROM patches)
               AND hash NOT IN (SELECT patch_hash FROM outputs WHERE patch_hash IS NOT NULL)"
        ),
        0,
        "不被引用的 blob"
    );
    // M3：快照、运行统计、修补与 patch_stale（启动检查核对前三项）
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM snapshots s WHERE member_count <>
               (SELECT COUNT(*) FROM snapshot_entries e WHERE e.snapshot_id = s.snapshot_id)
               OR purged_count <> (SELECT COUNT(*) FROM snapshot_entries e
                                    WHERE e.snapshot_id = s.snapshot_id AND e.purged = 1)"
        ),
        0,
        "快照的 member_count 与 purged_count"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM snapshot_entries e WHERE e.purged = 0
               AND NOT EXISTS (SELECT 1 FROM assets a WHERE a.asset_id = e.asset_id)"
        ),
        0,
        "资源被清除时它的快照条目都标为 purged"
    );
    let stat = |field: &str, cond: &str| -> i64 {
        count(&format!(
            "SELECT COUNT(*) FROM compile_runs r WHERE json_extract(r.stats_json, '$.{field}') <>
               (SELECT COUNT(*) FROM outputs o WHERE o.run = r.rid AND ({cond}))"
        ))
    };
    for (field, cond) in [
        ("ok", "o.status = 'ok'"),
        ("patched", "o.status = 'patched'"),
        ("cache_hits", "o.cache_hit = 1"),
        ("patch_stale", "o.patch = 'stale'"),
        ("skipped.review_state", "o.skip_reason = 'review_state'"),
        ("skipped.rating", "o.skip_reason = 'rating'"),
        ("skipped.missing_tags", "o.skip_reason = 'missing_tags'"),
        ("skipped.missing_nl", "o.skip_reason = 'missing_nl'"),
        ("skipped.missing_items", "o.skip_reason = 'missing_items'"),
        ("skipped.empty_output", "o.skip_reason = 'empty_output'"),
        (
            "warnings.unannotated",
            "o.status <> 'skipped' AND o.warnings & 1",
        ),
        (
            "warnings.unreviewed",
            "o.status <> 'skipped' AND o.warnings & 2",
        ),
        (
            "warnings.empty_content",
            "o.status <> 'skipped' AND o.warnings & 4",
        ),
    ] {
        assert_eq!(stat(field, cond), 0, "运行统计 {field}");
    }
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM compile_runs r WHERE json_extract(r.stats_json, '$.processed') <>
               (SELECT COUNT(*) FROM outputs o WHERE o.run = r.rid) + json_extract(r.stats_json, '$.failed')
               OR json_extract(r.stats_json, '$.members') <>
                  (SELECT member_count FROM snapshots s WHERE s.snapshot_id = r.snapshot_id)"
        ),
        0,
        "运行的 processed 与 members"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM outputs o JOIN output_cache c ON c.input_fingerprint = o.input_fingerprint
              WHERE o.skip_reason IS NOT c.skip_reason
                 OR (o.status <> 'skipped' AND o.warnings <> c.warnings)"
        ),
        0,
        "产物复制的跳过原因与警告与缓存一致"
    );
    // 修补的 stale：该目标对该资源最近一次的运行（按构建顺序：所属构建 seq 最大的）中，指纹不等于 base_fingerprint，
    // 或者那次运行所属的构建早于修补的基线构建（契约 8ceaadc）
    let latest = |col: &str| {
        format!(
            "(SELECT {col} FROM compile_runs r
                JOIN builds b ON b.build_id = r.build_id
                JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.asset_id = p.asset_id
                JOIN outputs o ON o.run = r.rid AND o.seq = e.seq
               WHERE r.target_id = p.target_id AND o.status <> 'skipped' ORDER BY b.seq DESC LIMIT 1)"
        )
    };
    let (fp, seq) = (latest("o.input_fingerprint"), latest("b.seq"));
    assert_eq!(
        count(&format!(
            "SELECT COUNT(*) FROM patches p
              WHERE p.stale <> COALESCE({fp} <> p.base_fingerprint OR {seq} < p.base_build_seq, 0)"
        )),
        0,
        "修补的 stale"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM outputs o JOIN compile_runs r ON r.rid = o.run
               JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.seq = o.seq
              WHERE o.patch = 'stale'
                AND NOT EXISTS (SELECT 1 FROM patches p WHERE p.target_id = r.target_id AND p.asset_id = e.asset_id)"
        ),
        0,
        "patch = stale 的产物有对应的修补（丢弃时改为 none）"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM patches p WHERE p.stale = 1 AND NOT EXISTS (SELECT 1 FROM issues i
               WHERE i.kind = 'patch_stale' AND i.subject = p.target_id || '/' || p.asset_id AND i.current = 1)"
        ) + count(
            "SELECT COUNT(*) FROM issues i WHERE i.kind = 'patch_stale' AND i.current = 1
               AND NOT EXISTS (SELECT 1 FROM patches p WHERE p.stale = 1
                                AND i.subject = p.target_id || '/' || p.asset_id)"
        ),
        0,
        "patch_stale：current 问题 ⇔ 条件成立"
    );
    assert_eq!(
        count(
            "SELECT COUNT(*) FROM compile_runs r WHERE r.status IN ('queued', 'running', 'done', 'failed', 'cancelled')
               AND r.job_id IS NOT NULL AND r.status <> (SELECT status FROM jobs j WHERE j.job_id = r.job_id)"
        ) + count(
            "SELECT COUNT(*) FROM exports x WHERE x.job_id IS NOT NULL
               AND x.status <> (SELECT status FROM jobs j WHERE j.job_id = x.job_id)"
        ),
        0,
        "运行与导出记录的状态随任务"
    );
}
