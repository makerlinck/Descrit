//! 组合根：读取配置，创建适配器，装配用例。被服务器（与后续的桌面）宿主共用。

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};

use descrit_app::{App, Clock, Event, EventSink, IdGen, ImportRoot, Ports};
use descrit_domain::Timestamp;
use descrit_jobs::{JobSignal, Scheduler};
use descrit_query::Queries;
use descrit_store::{DB_FILE, FsCas, FsFiles, FsStaging, ImageThumbnailer, OpenError, SqliteStore};
use serde::Deserialize;
use tokio::sync::broadcast;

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
    #[error("data directory {path}: {source}")]
    DataDir {
        path: PathBuf,
        source: std::io::Error,
    },
    #[error(transparent)]
    Database(#[from] OpenError),
    #[error("read connections: {0}")]
    Query(#[from] descrit_query::QueryError),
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
    #[serde(default)]
    pub allowed_hosts: Vec<String>,
    pub web_dir: Option<PathBuf>,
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
    /// 打开数据目录（不存在时创建）。数据库 schema 版本不一致时返回错误，不做迁移。
    pub fn open(data_dir: &Path, import_roots: &[PathBuf]) -> Result<Self, RuntimeError> {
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

        let (events, _) = broadcast::channel(EVENT_BUFFER);
        let signal = JobSignal::new();
        let ports = Ports {
            store: Arc::new(store),
            cas: Arc::new(cas),
            thumbs: Arc::new(thumbs),
            files: Arc::new(FsFiles),
            staging: Arc::new(staging),
            clock: Arc::new(SystemClock),
            ids: Arc::new(UlidGen(Mutex::new(ulid::Generator::new()))),
            events: Arc::new(BroadcastEvents(events.clone())),
            waker: Arc::new(signal.clone()),
        };
        Ok(Self {
            app: Arc::new(App::new(ports, roots)),
            queries: Arc::new(queries),
            events,
            signal,
            data_dir,
        })
    }

    /// 启动前的整理，必须在开始接受请求与启动调度器之前调用：清理上传暂存区中不再需要的数据
    /// （包括进程中断时尚未提交的批次）。此时没有正在接收的批次，所以也清理仍打开的会话。
    pub fn prepare(&self) -> Result<u64, descrit_app::AppError> {
        self.app.sweep_upload_staging(true)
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
