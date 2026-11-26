use std::io::IsTerminal;
use std::time::Duration;

use clap::Parser;
use descrit_runtime::SchedulerConfig;
use descrit_server::{Cli, Command, Settings, access_urls, dev_seed, start};
use tracing_subscriber::EnvFilter;

/// 关闭后等待阻塞线程（正在处理的任务项）结束的最长时间。超时则直接退出：任务保持 running，
/// 下次启动时续跑（导入项与资源在同一个事务里提交，中断不会重复计数）。
const EXIT_GRACE: Duration = Duration::from_secs(2);

fn main() -> anyhow::Result<()> {
    // 不用 #[tokio::main]：其运行时在退出时无限等待 spawn_blocking 的线程
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()?;
    let result = runtime.block_on(run());
    runtime.shutdown_timeout(EXIT_GRACE);
    result
}

async fn run() -> anyhow::Result<()> {
    // 日志写到标准错误；标准输出只有 token URL 与 dev-seed 的结果，便于脚本读取
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .init();
    let cli = Cli::parse();
    let settings = Settings::resolve(&cli)?;

    if let Some(Command::DevSeed {
        count,
        baselines,
        review,
        datasets,
    }) = cli.command
    {
        let started = std::time::Instant::now();
        let (n, review) = dev_seed(&settings, count, baselines, review, datasets).await?;
        println!(
            "seeded {n} assets into {} in {:.1?}",
            settings.data_dir.display(),
            started.elapsed()
        );
        if let Some(review) = review {
            println!("{review}");
        }
        return Ok(());
    }

    let listener = tokio::net::TcpListener::bind(settings.bind).await?;
    let (token, allowed_hosts) = (settings.token.clone(), settings.allowed_hosts.clone());
    let server = start(settings, listener, SchedulerConfig::default()).await?;
    let addr = server.addr();
    // 只打印能通过 Host 校验的地址；token 只打印到标准输出，不写入日志
    let urls = access_urls(addr, &allowed_hosts);
    for url in &urls {
        println!("{url}/#token={token}");
    }
    tracing::info!(%addr, "descrit-server listening");
    if addr.ip().is_unspecified() {
        tracing::info!(
            "listening on all interfaces; from other machines use a host listed in allowed_hosts"
        );
    }
    if urls.is_empty() {
        tracing::warn!(
            %addr,
            "no usable address: the Host check only accepts loopback names and allowed_hosts; add --allowed-host"
        );
    }

    shutdown_signal().await?;
    tracing::info!("shutting down");
    server.shutdown().await;
    Ok(())
}

/// 关闭信号：Ctrl-C；Unix 上另有 SIGTERM（systemd、容器），Windows 上另有 Ctrl-Break。
async fn shutdown_signal() -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut term = signal(SignalKind::terminate())?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r,
            _ = term.recv() => Ok(()),
        }
    }
    #[cfg(windows)]
    {
        let mut brk = tokio::signal::windows::ctrl_break()?;
        tokio::select! {
            r = tokio::signal::ctrl_c() => r,
            _ = brk.recv() => Ok(()),
        }
    }
    #[cfg(not(any(unix, windows)))]
    tokio::signal::ctrl_c().await
}
