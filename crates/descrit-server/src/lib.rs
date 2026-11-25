//! 服务器形态宿主：runtime + api，监听配置的地址。

use std::future::IntoFuture;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context, bail};
use clap::{Parser, Subcommand};
use descrit_api::{ApiConfig, ApiState};
use descrit_runtime::{FileConfig, Runtime, SchedulerConfig, SchedulerHandle, default_data_dir};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// 单次 files 请求中文件字节数的上限（流式落盘）。
pub const MAX_UPLOAD_BATCH_BYTES: u64 = 256 * 1024 * 1024;
/// 监听非 loopback 地址时，配置的 token 至少需要这么长。
pub const MIN_REMOTE_TOKEN_LEN: usize = 32;
const DEFAULT_BIND: &str = "127.0.0.1:8080";

#[derive(Debug, Parser)]
#[command(name = "descrit-server", version, about = "Descrit 服务器")]
pub struct Cli {
    /// 配置文件（TOML）
    #[arg(long)]
    pub config: Option<PathBuf>,
    /// 数据目录（默认：Linux 为 $XDG_DATA_HOME/descrit，Windows 为 %LOCALAPPDATA%\descrit）
    #[arg(long)]
    pub data_dir: Option<PathBuf>,
    /// 监听地址（默认 127.0.0.1:8080）
    #[arg(long)]
    pub bind: Option<SocketAddr>,
    /// 访问 token；不提供时每次启动随机生成
    #[arg(long, env = "DESCRIT_TOKEN", hide_env_values = true)]
    pub token: Option<String>,
    /// 允许路径导入的根目录（可重复）
    #[arg(long = "import-root")]
    pub import_roots: Vec<PathBuf>,
    /// 除 loopback 名称外允许的 Host（可重复）
    #[arg(long = "allowed-host")]
    pub allowed_hosts: Vec<String>,
    /// 前端构建产物目录（托管单页应用）
    #[arg(long)]
    pub web_dir: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Option<Command>,
}

#[derive(Debug, Subcommand)]
pub enum Command {
    /// 写入合成资源行（不含文件），用于查询性能测试
    DevSeed {
        #[arg(long)]
        count: u64,
    },
}

/// 合并后的设置：命令行参数 > DESCRIT_TOKEN 环境变量 > 配置文件 > 默认值。
#[derive(Debug, Clone)]
pub struct Settings {
    pub data_dir: PathBuf,
    pub bind: SocketAddr,
    pub token: String,
    pub import_roots: Vec<PathBuf>,
    pub allowed_hosts: Vec<String>,
    pub web_dir: Option<PathBuf>,
    pub max_upload_batch_bytes: u64,
}

impl Settings {
    pub fn resolve(cli: &Cli) -> anyhow::Result<Self> {
        let file = match &cli.config {
            Some(path) => FileConfig::load(path)?,
            None => FileConfig::default(),
        };
        let bind = match (&cli.bind, &file.bind) {
            (Some(b), _) => *b,
            (None, Some(b)) => b
                .parse()
                .with_context(|| format!("invalid bind address {b}"))?,
            (None, None) => DEFAULT_BIND.parse().expect("default bind"),
        };
        let configured = cli.token.clone().or(file.token);
        if configured.as_deref() == Some("") {
            bail!("token must not be empty");
        }
        if !bind.ip().is_loopback()
            && configured
                .as_ref()
                .is_none_or(|t| t.len() < MIN_REMOTE_TOKEN_LEN)
        {
            bail!(
                "listening on a non-loopback address requires a configured token of at least {MIN_REMOTE_TOKEN_LEN} characters"
            );
        }
        Ok(Self {
            data_dir: cli
                .data_dir
                .clone()
                .or(file.data_dir)
                .unwrap_or_else(default_data_dir),
            bind,
            token: configured.unwrap_or_else(descrit_api::random_token),
            import_roots: prefer_cli(&cli.import_roots, file.import_roots),
            allowed_hosts: prefer_cli(&cli.allowed_hosts, file.allowed_hosts),
            web_dir: cli.web_dir.clone().or(file.web_dir),
            max_upload_batch_bytes: MAX_UPLOAD_BATCH_BYTES,
        })
    }
}

/// 启动时打印的访问地址（不含 token 片段），每个都能通过 Host 校验：
/// - 监听 loopback 地址：该地址；
/// - 监听全部接口（0.0.0.0 / ::）：本机的 loopback 地址；
/// - 配置的 allowed_hosts：各自一条（没写端口时使用监听端口）。
///
/// 监听某个非 loopback 地址且没有配置 allowed_hosts 时为空：Host 校验只接受 loopback 名称与
/// allowed_hosts，这样的配置无法访问，由调用方提示。
pub fn access_urls(addr: SocketAddr, allowed_hosts: &[String]) -> Vec<String> {
    let port = addr.port();
    let mut urls = Vec::new();
    if addr.ip().is_loopback() {
        urls.push(format!("http://{addr}"));
    } else if addr.ip().is_unspecified() {
        urls.push(match addr {
            SocketAddr::V4(_) => format!("http://127.0.0.1:{port}"),
            SocketAddr::V6(_) => format!("http://[::1]:{port}"),
        });
    }
    for host in allowed_hosts {
        let has_port = host
            .rsplit_once(':')
            .is_some_and(|(h, p)| !h.ends_with(':') && p.bytes().all(|b| b.is_ascii_digit()))
            && !host.ends_with(']');
        urls.push(if has_port {
            format!("http://{host}")
        } else {
            format!("http://{host}:{port}")
        });
    }
    urls
}

/// 可重复的参数：命令行给出了就整体替换配置文件中的列表。
fn prefer_cli<T: Clone>(cli: &[T], file: Vec<T>) -> Vec<T> {
    if cli.is_empty() { file } else { cli.to_vec() }
}

/// 运行中的服务器。
pub struct RunningServer {
    addr: SocketAddr,
    stop: oneshot::Sender<()>,
    http: JoinHandle<std::io::Result<()>>,
    jobs: SchedulerHandle,
}

impl RunningServer {
    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// 停止接受请求，等待进行中的请求（最多 5 秒），再停止任务调度器。
    pub async fn shutdown(self) {
        let _ = self.stop.send(());
        let mut http = self.http;
        match tokio::time::timeout(Duration::from_secs(5), &mut http).await {
            Ok(Ok(Err(e))) => tracing::error!(error = %e, "http server failed"),
            Err(_) => http.abort(), // 例如仍有 WebSocket 连接
            _ => {}
        }
        self.jobs.shutdown().await;
    }
}

/// 打开数据目录、启动任务调度器与 HTTP 服务。
pub async fn start(
    settings: Settings,
    listener: TcpListener,
    jobs: SchedulerConfig,
) -> anyhow::Result<RunningServer> {
    let (data_dir, roots) = (settings.data_dir.clone(), settings.import_roots.clone());
    // 打开数据目录并完成启动前的整理，之后才启动调度器与 HTTP 服务
    let runtime = tokio::task::spawn_blocking(move || -> anyhow::Result<Runtime> {
        let runtime = Runtime::open(&data_dir, &roots)?;
        let removed = runtime.prepare()?;
        if removed > 0 {
            tracing::info!(count = removed, "removed stale upload staging data");
        }
        Ok(runtime)
    })
    .await??;
    let jobs = runtime.start_jobs(jobs);
    let config = ApiConfig {
        version: env!("CARGO_PKG_VERSION").to_string(),
        library_path: runtime.data_dir().to_string_lossy().into_owned(),
        token: settings.token,
        allowed_hosts: settings.allowed_hosts,
        web_dir: settings.web_dir,
        max_upload_batch_bytes: settings.max_upload_batch_bytes,
    };
    let state = ApiState::new(
        runtime.app.clone(),
        runtime.queries.clone(),
        runtime.events.clone(),
        config,
    );
    let addr = listener.local_addr()?;
    let (stop, stopped) = oneshot::channel::<()>();
    let http = tokio::spawn(
        axum::serve(listener, descrit_api::router(state))
            .with_graceful_shutdown(async {
                let _ = stopped.await;
            })
            .into_future(),
    );
    Ok(RunningServer {
        addr,
        stop,
        http,
        jobs,
    })
}

/// `dev-seed`：写入合成资源行。
pub async fn dev_seed(settings: &Settings, count: u64) -> anyhow::Result<u64> {
    let (data_dir, roots) = (settings.data_dir.clone(), settings.import_roots.clone());
    let n = tokio::task::spawn_blocking(move || -> anyhow::Result<u64> {
        let runtime = Runtime::open(&data_dir, &roots)?;
        Ok(runtime.app.dev_seed(count)?)
    })
    .await??;
    Ok(n)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cli(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once("descrit-server").chain(args.iter().copied())).unwrap()
    }

    #[test]
    fn cli_overrides_config_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("descrit.toml");
        std::fs::write(
            &path,
            "bind = \"127.0.0.1:9000\"\ntoken = \"from-file\"\nimport_roots = [\"/a\"]\n",
        )
        .unwrap();
        let p = path.to_str().unwrap();
        let s = Settings::resolve(&cli(&["--config", p])).unwrap();
        assert_eq!((s.bind.port(), s.token.as_str()), (9000, "from-file"));
        assert_eq!(s.import_roots, vec![PathBuf::from("/a")]);
        let s = Settings::resolve(&cli(&[
            "--config",
            p,
            "--bind",
            "127.0.0.1:9001",
            "--token",
            "cli",
            "--import-root",
            "/b",
        ]))
        .unwrap();
        assert_eq!((s.bind.port(), s.token.as_str()), (9001, "cli"));
        assert_eq!(s.import_roots, vec![PathBuf::from("/b")]);
    }

    #[test]
    fn printed_urls_pass_the_host_check() {
        let addr = |s: &str| s.parse::<SocketAddr>().unwrap();
        assert_eq!(
            access_urls(addr("127.0.0.1:8080"), &[]),
            vec!["http://127.0.0.1:8080"]
        );
        assert_eq!(
            access_urls(addr("[::1]:8080"), &[]),
            vec!["http://[::1]:8080"]
        );
        assert_eq!(
            access_urls(addr("0.0.0.0:8080"), &[]),
            vec!["http://127.0.0.1:8080"]
        );
        assert_eq!(
            access_urls(addr("[::]:8080"), &[]),
            vec!["http://[::1]:8080"]
        );
        assert_eq!(
            access_urls(
                addr("0.0.0.0:8080"),
                &[
                    "descrit.lan".into(),
                    "proxy.example:443".into(),
                    "[fd00::1]".into()
                ]
            ),
            vec![
                "http://127.0.0.1:8080",
                "http://descrit.lan:8080",
                "http://proxy.example:443",
                "http://[fd00::1]:8080"
            ]
        );
        assert!(access_urls(addr("192.168.1.5:8080"), &[]).is_empty());
        assert_eq!(
            access_urls(addr("192.168.1.5:8080"), &["192.168.1.5".into()]),
            vec!["http://192.168.1.5:8080"]
        );
    }

    #[test]
    fn random_token_and_remote_bind_rules() {
        let s = Settings::resolve(&cli(&["--data-dir", "/tmp/x"])).unwrap();
        assert_eq!(s.token.len(), 64);
        assert!(Settings::resolve(&cli(&["--bind", "0.0.0.0:8080"])).is_err());
        assert!(Settings::resolve(&cli(&["--bind", "0.0.0.0:8080", "--token", "short"])).is_err());
        let long = "x".repeat(32);
        assert!(Settings::resolve(&cli(&["--bind", "0.0.0.0:8080", "--token", &long])).is_ok());
        assert!(Settings::resolve(&cli(&["--token", ""])).is_err());
    }
}
