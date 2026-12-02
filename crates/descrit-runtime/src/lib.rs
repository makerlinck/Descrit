//! 组合根：读取配置，创建适配器，装配用例。被服务器（与后续的桌面）宿主共用。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use descrit_app::{
    App, CallLog, Cancel, ChatReply, ChatRequest, Clock, EndpointPolicy, Event, EventSink,
    ExportRoot, IdGen, ImportRoot, LlmClient, LlmEndpoint, ModelListing, Ports, RegionCall,
    RegionClient, RegionEndpoint, RemoteError, RgbaImage, UnavailableKind,
};
use descrit_domain::{RegionInfo, RegionQuery, Timestamp};
use descrit_jobs::{JobSignal, Scheduler};
use descrit_query::Queries;
use descrit_store::{DB_FILE, FsCas, FsFiles, FsStaging, ImageThumbnailer, OpenError, SqliteStore};
use serde::Deserialize;
use tokio::sync::broadcast;

pub use descrit_app::Models;
pub use descrit_jobs::{SchedulerConfig, SchedulerHandle};

/// 只读连接池大小。
const READ_CONNECTIONS: usize = 4;
/// 事件广播缓冲；客户端落后超过它时断开重连。
const EVENT_BUFFER: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError {
    #[error("cannot read config file {path}: {source}")]
    ConfigRead {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("invalid config file {path}: {source}")]
    ConfigParse {
        path: PathBuf,
        source: Box<toml::de::Error>,
    },
    #[error("import root {path}: {source}")]
    ImportRoot {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("export root {path}: {source}")]
    ExportRoot {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error("data directory {path}: {source}")]
    DataDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Database(#[from] OpenError),
    #[error("read connections: {0}")]
    Query(#[from] descrit_query::QueryError),
    #[error("invalid setting {name}: {message}")]
    Setting { name: &'static str, message: String },
    #[error("credentials: {0}")]
    Secrets(#[from] descrit_store::SecretsOpenError),
}

/// `session_idle_minutes` 的取值范围与默认值（12 小时）。
pub const SESSION_IDLE_MINUTES: std::ops::RangeInclusive<u64> = 5..=43_200;
pub const DEFAULT_SESSION_IDLE_MINUTES: u64 = 720;
/// 模型会话默认空闲多久后卸载。
pub const DEFAULT_MODEL_IDLE_UNLOAD_MINUTES: u64 = 10;

/// 配置文件的 `[ml]` 表。
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MlFileConfig {
    pub models_dir: Option<PathBuf>,
    pub onnxruntime: Option<PathBuf>,
    pub execution_providers: Option<Vec<String>>,
    pub intra_threads: Option<usize>,
    pub model_idle_unload_minutes: Option<u64>,
}

/// 推理的设置（配置文件 `[ml]` 与命令行合并之后）。
#[derive(Debug, Clone, PartialEq)]
pub struct MlSettings {
    /// 默认 `<data>/models`
    pub models_dir: Option<PathBuf>,
    /// ONNX Runtime 动态库；不提供时按 `ORT_DYLIB_PATH`、`<data>/runtime/`、可执行文件所在目录查找
    pub onnxruntime: Option<PathBuf>,
    /// 默认 ["cpu"]
    pub execution_providers: Vec<String>,
    /// 0 表示由 ONNX Runtime 决定
    pub intra_threads: usize,
    pub model_idle_unload: Duration,
}

impl Default for MlSettings {
    fn default() -> Self {
        Self {
            models_dir: None,
            onnxruntime: None,
            execution_providers: vec!["cpu".into()],
            intra_threads: 0,
            model_idle_unload: Duration::from_secs(DEFAULT_MODEL_IDLE_UNLOAD_MINUTES * 60),
        }
    }
}

impl MlSettings {
    pub fn from_file(file: &MlFileConfig) -> Self {
        let d = Self::default();
        Self {
            models_dir: file.models_dir.clone(),
            onnxruntime: file.onnxruntime.clone(),
            execution_providers: file
                .execution_providers
                .clone()
                .unwrap_or(d.execution_providers),
            intra_threads: file.intra_threads.unwrap_or(0),
            model_idle_unload: file
                .model_idle_unload_minutes
                .map_or(d.model_idle_unload, |m| Duration::from_secs(m * 60)),
        }
    }
}

/// 配置文件的 `[net]` 表（出站 HTTP）。
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NetFileConfig {
    /// 不设置：环境变量 HTTPS_PROXY / HTTP_PROXY / ALL_PROXY / NO_PROXY 与系统代理设置；`"none"`：不用代理；
    /// 否则为代理 URL（http、https、socks5 或 socks5h）
    pub proxy: Option<String>,
}

/// 配置文件的 `[fetch]` 表（自动获取的来源）。
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchFileConfig {
    /// NuGet v3 flat container 的根地址，按顺序尝试
    pub nuget_sources: Option<Vec<String>>,
    /// Hugging Face 端点，按顺序尝试
    pub huggingface_endpoints: Option<Vec<String>>,
}

/// 出站网络与自动获取的设置（配置文件 `[net]`、`[fetch]` 与环境变量 `HF_ENDPOINT` 合并、校验之后）。
#[derive(Debug, Clone, PartialEq)]
pub struct FetchSettings {
    pub proxy: descrit_net::ProxySetting,
    /// 都是 https，没有末尾的 `/`，至少一个
    pub nuget_sources: Vec<String>,
    /// 同上；`HF_ENDPOINT` 设置时排在最前（去重）
    pub huggingface_endpoints: Vec<String>,
}

impl Default for FetchSettings {
    fn default() -> Self {
        Self {
            proxy: descrit_net::ProxySetting::System,
            nuget_sources: vec![descrit_ml::DEFAULT_NUGET_SOURCE.into()],
            huggingface_endpoints: vec![descrit_ml::DEFAULT_HUGGINGFACE_ENDPOINT.into()],
        }
    }
}

impl FetchSettings {
    /// 合并并校验：来源必须是 https（不带凭据、查询串与片段），主机不能是字面 IP 或 `localhost`（与下载时的
    /// 出站防护一致：它们一定会被拦截），列表不能为空，代理必须是 URL 或 `"none"`。解析到内网的域名在启动时看不出来，
    /// 下载时被拦截：内网镜像只能经代理使用。`hf_endpoint` 为环境变量 `HF_ENDPOINT` 的值：它也被其它工具使用，
    /// 不合法时记一条警告后忽略，不阻止启动。
    pub fn resolve(
        net: &NetFileConfig,
        fetch: &FetchFileConfig,
        hf_endpoint: Option<&str>,
    ) -> Result<Self, RuntimeError> {
        let proxy = descrit_net::ProxySetting::parse(net.proxy.as_deref()).map_err(|message| {
            RuntimeError::Setting {
                name: "net.proxy",
                message,
            }
        })?;
        let defaults = Self::default();
        let sources =
            |name: &'static str, configured: &Option<Vec<String>>, default: Vec<String>| {
                let Some(list) = configured else {
                    return Ok(default);
                };
                if list.is_empty() {
                    return Err(RuntimeError::Setting {
                        name,
                        message: "at least one source is required".into(),
                    });
                }
                let mut out: Vec<String> = Vec::new();
                for raw in list {
                    let base = descrit_net::validate_https_base(raw)
                        .map_err(|message| RuntimeError::Setting { name, message })?;
                    if !out.contains(&base) {
                        out.push(base);
                    }
                }
                Ok(out)
            };
        let nuget_sources = sources(
            "fetch.nuget_sources",
            &fetch.nuget_sources,
            defaults.nuget_sources,
        )?;
        let mut huggingface_endpoints = sources(
            "fetch.huggingface_endpoints",
            &fetch.huggingface_endpoints,
            defaults.huggingface_endpoints,
        )?;
        if let Some(raw) = hf_endpoint.map(str::trim).filter(|v| !v.is_empty()) {
            match descrit_net::validate_https_base(raw) {
                Ok(base) => {
                    huggingface_endpoints.retain(|e| *e != base);
                    huggingface_endpoints.insert(0, base);
                }
                Err(message) => {
                    tracing::warn!(%message, "ignoring HF_ENDPOINT: not a valid download source");
                }
            }
        }
        Ok(Self {
            proxy,
            nuget_sources,
            huggingface_endpoints,
        })
    }
}

/// 凭据文件（`<data>/secrets.bin`）的密钥从哪里取：环境变量 `DESCRIT_SECRET_KEY` 的值（base64 编码的 32 字节，
/// 由宿主读取）优先，其次是配置的 `secret_key_file`；都没有时用 `<data>/secret.key`（不存在时生成）。
#[derive(Clone, Default)]
pub struct SecretKeyConfig {
    pub env: Option<String>,
    pub file: Option<PathBuf>,
}

impl std::fmt::Debug for SecretKeyConfig {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretKeyConfig")
            .field("env", &self.env.as_ref().map(|_| "***"))
            .field("file", &self.file)
            .finish()
    }
}

impl SecretKeyConfig {
    /// 环境变量 `DESCRIT_SECRET_KEY` 与配置文件的 `secret_key_file`。
    pub fn from_env(file: Option<PathBuf>) -> Self {
        Self {
            env: std::env::var(descrit_store::SECRET_KEY_ENV)
                .ok()
                .filter(|v| !v.trim().is_empty()),
            file,
        }
    }
}

/// 打开数据目录时的选项。
#[derive(Clone)]
pub struct RuntimeOptions {
    pub data_dir: PathBuf,
    pub import_roots: Vec<PathBuf>,
    /// 导出根目录（`<data>/exports` 总是可用，不必列出）
    pub export_roots: Vec<PathBuf>,
    pub ml: MlSettings,
    /// 出站网络与自动获取
    pub fetch: FetchSettings,
    /// 测试注入点：替换推理端口（例如 `descrit_app::testing::FakeModels`），不需要 ONNX Runtime
    pub models: Option<Arc<dyn Models>>,
    /// 凭据文件的密钥
    pub secret_key: SecretKeyConfig,
}

/// 配置文件（TOML）。命令行参数优先于配置文件。
#[derive(Debug, Default, Clone, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FileConfig {
    pub data_dir: Option<PathBuf>,
    pub bind: Option<String>,
    pub token: Option<String>,
    #[serde(default)]
    pub import_roots: Vec<PathBuf>,
    /// 导出根目录（与 import_roots 相同的写法）；`<data>/exports` 总是可用
    #[serde(default)]
    pub export_roots: Vec<PathBuf>,
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    pub web_dir: Option<PathBuf>,
    /// 会话空闲过期（分钟），5..=43200，默认 720
    pub session_idle_minutes: Option<u64>,
    /// 凭据文件的密钥文件（内容为 base64 编码的 32 字节）；环境变量 `DESCRIT_SECRET_KEY` 优先
    pub secret_key_file: Option<PathBuf>,
    #[serde(default)]
    pub ml: MlFileConfig,
    #[serde(default)]
    pub net: NetFileConfig,
    #[serde(default)]
    pub fetch: FetchFileConfig,
}

impl FileConfig {
    pub fn load(path: &Path) -> Result<Self, RuntimeError> {
        let text = std::fs::read_to_string(path).map_err(|source| RuntimeError::ConfigRead {
            path: path.to_path_buf(),
            source,
        })?;
        toml::from_str(&text).map_err(|e| RuntimeError::ConfigParse {
            path: path.to_path_buf(),
            source: Box::new(e),
        })
    }
}

/// 默认数据目录：
/// - Windows：`%LOCALAPPDATA%\descrit`；
/// - 其它平台：`$XDG_DATA_HOME/descrit`，通常是 `~/.local/share/descrit`。
pub fn default_data_dir() -> PathBuf {
    let var = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty());
    if cfg!(windows) {
        if let Some(local) = var("LOCALAPPDATA") {
            return PathBuf::from(local).join("descrit");
        }
        let profile = var("USERPROFILE").map_or_else(|| PathBuf::from("."), PathBuf::from);
        return profile.join("AppData").join("Local").join("descrit");
    }
    if let Some(xdg) = var("XDG_DATA_HOME") {
        return PathBuf::from(xdg).join("descrit");
    }
    let home = var("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from);
    home.join(".local").join("share").join("descrit")
}

struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> Timestamp {
        let ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        Timestamp::from_unix_millis(ms)
    }
}

/// 单调递增的 ULID（同一毫秒内也保持有序）。
struct UlidGen(Mutex<ulid::Generator>);

impl IdGen for UlidGen {
    fn ulid(&self) -> ulid::Ulid {
        let mut g = self.0.lock().expect("ulid generator");
        g.generate().unwrap_or_else(|_| ulid::Ulid::generate())
    }
}

/// 事件广播（实现 app 的 `EventSink` 端口）。
struct BroadcastEvents(broadcast::Sender<Event>);

impl EventSink for BroadcastEvents {
    fn publish(&self, event: Event) {
        // 没有订阅者时发送失败，忽略即可
        let _ = self.0.send(event);
    }
}

/// 装配好的核心：用例、查询与事件。
pub struct Runtime {
    pub app: Arc<App>,
    pub queries: Arc<Queries>,
    pub events: broadcast::Sender<Event>,
    signal: JobSignal,
    data_dir: PathBuf,
}

impl Runtime {
    /// 打开数据目录（不存在时创建），推理使用默认设置。
    pub fn open(data_dir: &Path, import_roots: &[PathBuf]) -> Result<Self, RuntimeError> {
        Self::open_with(RuntimeOptions {
            data_dir: data_dir.to_path_buf(),
            import_roots: import_roots.to_vec(),
            export_roots: Vec::new(),
            ml: MlSettings::default(),
            fetch: FetchSettings::default(),
            models: None,
            secret_key: SecretKeyConfig::default(),
        })
    }

    /// 打开数据目录（不存在时创建）。数据库 schema 版本不一致时返回错误，不做迁移。
    pub fn open_with(options: RuntimeOptions) -> Result<Self, RuntimeError> {
        let data_dir = options.data_dir.as_path();
        let import_roots = options.import_roots.as_slice();
        let dir_err = |source| RuntimeError::DataDir {
            path: data_dir.to_path_buf(),
            source,
        };
        std::fs::create_dir_all(data_dir).map_err(dir_err)?;
        let data_dir = descrit_store::canonicalize(data_dir).map_err(dir_err)?;

        let roots = import_roots
            .iter()
            .map(|p| {
                let path =
                    descrit_store::canonicalize(p).map_err(|source| RuntimeError::ImportRoot {
                        path: p.clone(),
                        source,
                    })?;
                let label = path.file_name().map_or_else(
                    || path.to_string_lossy().into_owned(),
                    |n| n.to_string_lossy().into_owned(),
                );
                Ok(ImportRoot { path, label })
            })
            .collect::<Result<Vec<_>, RuntimeError>>()?;

        // 导出根目录：<data>/exports 总是可用（不存在时创建），其余来自配置（必须已存在）
        let default_exports = data_dir.join("exports");
        std::fs::create_dir_all(&default_exports).map_err(|source| RuntimeError::ExportRoot {
            path: default_exports.clone(),
            source,
        })?;
        let mut export_roots = Vec::new();
        for p in std::iter::once(&default_exports).chain(&options.export_roots) {
            let path =
                descrit_store::canonicalize(p).map_err(|source| RuntimeError::ExportRoot {
                    path: p.clone(),
                    source,
                })?;
            if export_roots.iter().any(|r: &ExportRoot| r.path == path) {
                continue;
            }
            let label = path.file_name().map_or_else(
                || path.to_string_lossy().into_owned(),
                |n| n.to_string_lossy().into_owned(),
            );
            export_roots.push(ExportRoot { path, label });
        }

        let db_path = data_dir.join(DB_FILE);
        let store = SqliteStore::open(&db_path)?;
        let queries = Queries::open(&db_path, READ_CONNECTIONS)?;
        let fs_err = |path: PathBuf| move |source| RuntimeError::DataDir { path, source };
        let cas = FsCas::new(data_dir.join("cas"), data_dir.join("tmp/cas"))
            .map_err(fs_err(data_dir.join("cas")))?;
        let thumbs = ImageThumbnailer::new(data_dir.join("cache/thumbs"))
            .map_err(fs_err(data_dir.join("cache/thumbs")))?;
        let staging = FsStaging::new(data_dir.join("tmp/uploads"))
            .map_err(fs_err(data_dir.join("tmp/uploads")))?;
        let thumbs = Arc::new(thumbs);
        let net = open_net(&options.fetch);
        let models: Arc<dyn Models> = match options.models {
            Some(models) => models,
            None => open_models(&options.ml, &options.fetch, &data_dir, net.clone())?,
        };
        let (llm, region): (Arc<dyn LlmClient>, Arc<dyn RegionClient>) = match net {
            Some(client) => {
                let clients = descrit_llm::RemoteClients::new(client);
                (clients.llm, clients.region)
            }
            None => (Arc::new(NoNetwork), Arc::new(NoNetwork)),
        };
        let (secrets, key_source) = descrit_store::open_data_dir_secrets(
            options.secret_key.env.as_deref(),
            options.secret_key.file.as_deref(),
            &data_dir,
        )?;
        if let descrit_store::KeySource::DataDir {
            path,
            created: true,
        } = &key_source
        {
            tracing::warn!(
                path = %path.display(),
                "generated a key for the credentials file; keep it with the data directory (without it the saved credentials cannot be read), or configure DESCRIT_SECRET_KEY or secret_key_file"
            );
        }
        if let Some((path, mode)) = key_source.loose_permissions() {
            tracing::warn!(
                path = %path.display(),
                mode = %format!("{mode:o}"),
                "the key file for the credentials file can be read by other users; restrict it to the owner (chmod 600)"
            );
        }

        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let signal = JobSignal::new();
        let ports = Ports {
            store: Arc::new(store),
            cas: Arc::new(cas),
            thumbs: thumbs.clone(),
            decoder: thumbs,
            models,
            files: Arc::new(FsFiles),
            staging: Arc::new(staging),
            clock: Arc::new(SystemClock),
            ids: Arc::new(UlidGen(Mutex::new(ulid::Generator::new()))),
            events: Arc::new(BroadcastEvents(events.clone())),
            waker: Arc::new(signal.clone()),
            exports: Arc::new(descrit_export::FsExports),
            llm,
            region,
            secrets: Arc::new(secrets),
            endpoints: Arc::new(NetEndpoints),
        };
        Ok(Self {
            app: Arc::new(App::new(ports, roots, export_roots)),
            queries: Arc::new(queries),
            events,
            signal,
            data_dir,
        })
    }

    /// 启动前的整理，必须在开始接受请求与启动调度器之前调用：清理上传暂存区中不再需要的数据
    /// （包括进程中断时尚未提交的批次；此时没有正在接收的批次，所以也清理仍打开的会话）与不再需要的下载
    /// staging，并把模型标签表登记为参考词库。返回清理的暂存数据数（不含下载 staging）。
    pub fn prepare(&self) -> Result<u64, descrit_app::AppError> {
        let removed = self.app.sweep_upload_staging(true)?;
        // 排队中、进行中（重启后续跑）与失败（可以重试）的获取任务保留 staging，其余删除
        self.app.sweep_fetch_staging()?;
        // 扫描到的模型标签表登记为参考词库（默认启用、booru 分类），新用户不需要任何设置
        self.app.register_model_references()?;
        Ok(removed)
    }

    /// 在当前 tokio 运行时上启动任务调度器（启动时续跑中断的任务）。
    pub fn start_jobs(&self, config: SchedulerConfig) -> SchedulerHandle {
        let sink: Arc<dyn EventSink> = Arc::new(BroadcastEvents(self.events.clone()));
        Scheduler::new(self.app.clone(), sink, self.signal.clone(), config).spawn()
    }

    /// 数据目录的绝对路径。
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }
}

/// 出站 HTTP 客户端（自动获取与远程推理共用）。无法创建时（例如系统的根证书无法读取）记一条警告，服务照常运行，
/// 只是自动获取与远程推理总是失败。
fn open_net(fetch: &FetchSettings) -> Option<descrit_net::Client> {
    let net = descrit_net::NetConfig {
        proxy: fetch.proxy.clone(),
        ..descrit_net::NetConfig::new(format!("Descrit/{}", env!("CARGO_PKG_VERSION")))
    };
    match descrit_net::Client::new(net) {
        Ok(client) => Some(client),
        Err(e) => {
            tracing::warn!(error = %e, "cannot create the HTTP client; fetching runtimes and models and remote annotation are unavailable");
            None
        }
    }
}

/// 出站 HTTP 客户端无法创建时的远程推理端口：每个请求都是连接错误。
struct NoNetwork;

fn no_network() -> RemoteError {
    RemoteError::Unavailable {
        kind: UnavailableKind::Connect,
        status: None,
        message: "the HTTP client is unavailable".into(),
    }
}

impl LlmClient for NoNetwork {
    fn chat(
        &self,
        _: &LlmEndpoint,
        _: &ChatRequest,
        _: &mut CallLog,
        _: &Cancel,
    ) -> Result<ChatReply, RemoteError> {
        Err(no_network())
    }

    fn list_models(&self, _: &LlmEndpoint, _: &Cancel) -> Result<Vec<ModelListing>, RemoteError> {
        Err(no_network())
    }

    fn encode_image(&self, image: &RgbaImage, max_edge: u32) -> Result<Vec<u8>, RemoteError> {
        descrit_llm::image::encode_jpeg(image, max_edge).map(|e| e.jpeg)
    }
}

impl RegionClient for NoNetwork {
    fn info(&self, _: &RegionEndpoint, _: &Cancel) -> Result<RegionInfo, RemoteError> {
        Err(no_network())
    }

    fn locate(
        &self,
        _: &RegionEndpoint,
        _: &RgbaImage,
        _: u32,
        _: &[RegionQuery],
        _: u32,
        _: &mut CallLog,
        _: &Cancel,
    ) -> Result<RegionCall, RemoteError> {
        Err(no_network())
    }

    fn encode_image(&self, image: &RgbaImage, max_edge: u32) -> Result<Vec<u8>, RemoteError> {
        descrit_llm::image::encode_jpeg(image, max_edge).map(|e| e.jpeg)
    }
}

/// 提供方 base_url 的规则与出站请求的防护一致（descrit-net）。
struct NetEndpoints;

impl EndpointPolicy for NetEndpoints {
    fn base_url(&self, raw: &str) -> Result<String, String> {
        descrit_net::validate_endpoint_base(raw)
    }
}

/// 推理端口：模型目录默认为 `<data>/models`（不存在时创建）。没有出站 HTTP 客户端时自动获取总是失败。
fn open_models(
    ml: &MlSettings,
    fetch: &FetchSettings,
    data_dir: &Path,
    net: Option<descrit_net::Client>,
) -> Result<Arc<dyn Models>, RuntimeError> {
    let models_dir = ml
        .models_dir
        .clone()
        .unwrap_or_else(|| data_dir.join("models"));
    std::fs::create_dir_all(&models_dir).map_err(|source| RuntimeError::DataDir {
        path: models_dir.clone(),
        source,
    })?;
    let models_dir =
        descrit_store::canonicalize(&models_dir).map_err(|source| RuntimeError::DataDir {
            path: models_dir.clone(),
            source,
        })?;
    let models = descrit_ml::OrtModels::open(descrit_ml::MlConfig {
        models_dir,
        data_dir: data_dir.to_path_buf(),
        onnxruntime: ml.onnxruntime.clone(),
        execution_providers: ml.execution_providers.clone(),
        intra_threads: ml.intra_threads,
        model_idle_unload: ml.model_idle_unload,
        nuget_sources: fetch.nuget_sources.clone(),
        huggingface_endpoints: fetch.huggingface_endpoints.clone(),
    });
    let models = match net {
        Some(client) => models.with_net(client),
        None => models,
    };
    Ok(Arc::new(models))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("descrit.toml");
        std::fs::write(
            &path,
            "data_dir = \"/srv/descrit\"\nbind = \"0.0.0.0:8080\"\nimport_roots = [\"/srv/images\"]\nallowed_hosts = [\"descrit.lan\"]\n",
        )
        .unwrap();
        let c = FileConfig::load(&path).unwrap();
        assert_eq!(c.data_dir, Some(PathBuf::from("/srv/descrit")));
        assert_eq!(c.import_roots, vec![PathBuf::from("/srv/images")]);
        assert_eq!(c.allowed_hosts, vec!["descrit.lan".to_string()]);
        std::fs::write(&path, "unknown = 1\n").unwrap();
        assert!(matches!(
            FileConfig::load(&path),
            Err(RuntimeError::ConfigParse { .. })
        ));
        std::fs::write(
            &path,
            "[net]\nproxy = \"none\"\n[fetch]\nnuget_sources = [\"https://nuget.example/v3-flatcontainer/\"]\n",
        )
        .unwrap();
        let c = FileConfig::load(&path).unwrap();
        assert_eq!(c.net.proxy.as_deref(), Some("none"));
        let s = FetchSettings::resolve(&c.net, &c.fetch, None).unwrap();
        assert_eq!(s.proxy, descrit_net::ProxySetting::Disabled);
        assert_eq!(s.nuget_sources, ["https://nuget.example/v3-flatcontainer"]);
        assert_eq!(s.huggingface_endpoints, ["https://huggingface.co"]);
        std::fs::write(&path, "[fetch]\nmirrors = []\n").unwrap();
        assert!(matches!(
            FileConfig::load(&path),
            Err(RuntimeError::ConfigParse { .. })
        ));
    }

    /// 来源必须是 https、不能为空；HF_ENDPOINT 排在最前（去重），不合法时忽略；代理只能是 URL 或 none。
    #[test]
    fn fetch_settings_validation() {
        let net = NetFileConfig::default();
        let fetch = |nuget: Option<&[&str]>, hf: Option<&[&str]>| FetchFileConfig {
            nuget_sources: nuget.map(|l| l.iter().map(ToString::to_string).collect()),
            huggingface_endpoints: hf.map(|l| l.iter().map(ToString::to_string).collect()),
        };
        assert_eq!(
            FetchSettings::resolve(&net, &FetchFileConfig::default(), None).unwrap(),
            FetchSettings::default()
        );
        for (bad, name) in [
            (
                fetch(Some(&["http://nuget.example"]), None),
                "fetch.nuget_sources",
            ),
            (fetch(Some(&[]), None), "fetch.nuget_sources"),
            (
                fetch(None, Some(&["https://user:pw@hf.example"])),
                "fetch.huggingface_endpoints",
            ),
            (
                fetch(None, Some(&["https://hf.example/?a=1"])),
                "fetch.huggingface_endpoints",
            ),
            // 与下载时的出站防护一致：字面 IP 与 localhost 一定会被拦截
            (
                fetch(Some(&["https://192.168.1.10/nuget"]), None),
                "fetch.nuget_sources",
            ),
            (
                fetch(None, Some(&["https://localhost:8443"])),
                "fetch.huggingface_endpoints",
            ),
        ] {
            match FetchSettings::resolve(&net, &bad, None) {
                Err(RuntimeError::Setting { name: n, .. }) => assert_eq!(n, name),
                other => panic!("expected a setting error for {bad:?}, got {other:?}"),
            }
        }
        let hf = fetch(
            None,
            Some(&["https://huggingface.co", "https://hf-mirror.com/"]),
        );
        assert_eq!(
            FetchSettings::resolve(&net, &hf, Some("https://hf-mirror.com"))
                .unwrap()
                .huggingface_endpoints,
            ["https://hf-mirror.com", "https://huggingface.co"]
        );
        assert_eq!(
            FetchSettings::resolve(&net, &hf, Some("http://127.0.0.1:8080"))
                .unwrap()
                .huggingface_endpoints,
            ["https://huggingface.co", "https://hf-mirror.com"],
            "不合法的 HF_ENDPOINT 被忽略"
        );
        for ignored in ["https://10.0.0.5", "https://localhost/"] {
            assert_eq!(
                FetchSettings::resolve(&net, &hf, Some(ignored))
                    .unwrap()
                    .huggingface_endpoints,
                ["https://huggingface.co", "https://hf-mirror.com"],
                "字面 IP 与 localhost 的 HF_ENDPOINT 被忽略：{ignored}"
            );
        }
        let proxy = |p: &str| NetFileConfig {
            proxy: Some(p.into()),
        };
        assert_eq!(
            FetchSettings::resolve(
                &proxy("http://127.0.0.1:7890"),
                &FetchFileConfig::default(),
                None
            )
            .unwrap()
            .proxy,
            descrit_net::ProxySetting::Url("http://127.0.0.1:7890".into())
        );
        assert_eq!(
            FetchSettings::resolve(
                &proxy("socks5h://127.0.0.1:1080"),
                &FetchFileConfig::default(),
                None
            )
            .unwrap()
            .proxy,
            descrit_net::ProxySetting::Url("socks5h://127.0.0.1:1080".into())
        );
        assert!(matches!(
            FetchSettings::resolve(
                &proxy("socks4://127.0.0.1:1080"),
                &FetchFileConfig::default(),
                None
            ),
            Err(RuntimeError::Setting {
                name: "net.proxy",
                ..
            })
        ));
    }

    #[test]
    fn opens_data_dir_and_rejects_missing_import_root() {
        let dir = tempfile::tempdir().unwrap();
        let rt = Runtime::open(&dir.path().join("data"), &[dir.path().to_path_buf()]).unwrap();
        assert!(rt.data_dir().join(DB_FILE).exists());
        assert_eq!(rt.app.import_roots().len(), 1);
        drop(rt);
        assert!(matches!(
            Runtime::open(&dir.path().join("data"), &[dir.path().join("missing")]),
            Err(RuntimeError::ImportRoot { .. })
        ));
    }
}
