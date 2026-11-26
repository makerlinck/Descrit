//! WAL 检查点在后台线程中进行（M2b WP-E）。
//!
//! 写连接的自动检查点在越过阈值的那次提交的末尾同步执行：把 WAL 中的页写回数据库文件并 fsync。
//! `synchronous = NORMAL` 的 WAL 模式下提交本身不 fsync，检查点是写入路径上唯一的 fsync；它落在哪个请求上取决于
//! WAL 的大小（发起 1 万成员的批次写约 3 MB，几乎每次都越过默认的 1 000 页），在慢盘上（开发机的 WSL 虚拟磁盘）
//! 一次约 100–300 ms，使「决定」这样只改一行的请求 p95 达到 180 ms。
//!
//! 这里由一个独立的连接每 [`CHECKPOINT_INTERVAL`] 做一次 PASSIVE 检查点（不等待、不阻塞读写），写连接的自动检查点
//! 阈值提高到 [`FALLBACK_PAGES`]：后台线程跟不上或出错时 WAL 仍然有界。持久性不变（提交照旧只追加 WAL）。

use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;

use rusqlite::Connection;

/// 后台检查点的间隔。
pub(crate) const CHECKPOINT_INTERVAL: Duration = Duration::from_millis(500);

/// 写连接的自动检查点阈值（页；4 KiB 的页时约 64 MiB）：只在后台线程跟不上时起作用。
pub(crate) const FALLBACK_PAGES: i64 = 16_384;

/// 连续失败时两次警告日志之间至多相隔的检查点次数（× [`CHECKPOINT_INTERVAL`] = 60 s）。
const MAX_LOG_GAP: u64 = 120;

/// 后台检查点线程；drop 时停止并等待线程结束（至多等一次正在进行的检查点）。
pub(crate) struct Checkpointer {
    stop: Arc<(Mutex<bool>, Condvar)>,
    handle: Option<JoinHandle<()>>,
}

impl Checkpointer {
    /// 为 `path` 的数据库（已由写连接设为 WAL 模式）启动后台检查点。
    pub(crate) fn start(path: &Path) -> std::io::Result<Self> {
        let conn = Connection::open(path).map_err(std::io::Error::other)?;
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let flag = Arc::clone(&stop);
        let handle = std::thread::Builder::new()
            .name("descrit-checkpoint".into())
            .spawn(move || run(&conn, &flag))?;
        Ok(Self {
            stop,
            handle: Some(handle),
        })
    }
}

/// 后台检查点连续失败时的日志节流（只节流日志：检查点照常每个间隔再试一次）。第一次失败立即记录，之后两次记录
/// 之间的失败次数从 1 起每次加倍，至多 [`MAX_LOG_GAP`]（约 60 s 一条）；恢复（之后第一次成功）时记录一次，带上
/// 期间失败的次数。
#[derive(Debug, Default)]
struct FailureLog {
    /// 连续失败的次数
    failures: u64,
    /// 失败次数到达它时记录下一条
    next: u64,
    /// 下一个记录间隔（失败次数）
    gap: u64,
}

/// [`FailureLog`] 要求记录的日志。
#[derive(Debug, PartialEq, Eq)]
enum Report {
    Quiet,
    Failed { failures: u64 },
    Recovered { failures: u64 },
}

impl FailureLog {
    fn failed(&mut self) -> Report {
        self.failures += 1;
        if self.failures == 1 {
            (self.next, self.gap) = (1, 1);
        }
        if self.failures < self.next {
            return Report::Quiet;
        }
        self.next = self.failures + self.gap;
        self.gap = (self.gap * 2).min(MAX_LOG_GAP);
        Report::Failed {
            failures: self.failures,
        }
    }

    fn succeeded(&mut self) -> Report {
        match std::mem::take(self).failures {
            0 => Report::Quiet,
            failures => Report::Recovered { failures },
        }
    }
}

fn run(conn: &Connection, stop: &(Mutex<bool>, Condvar)) {
    let (lock, cv) = stop;
    let mut log = FailureLog::default();
    loop {
        {
            let guard = lock.lock().unwrap_or_else(PoisonError::into_inner);
            let (guard, _) = cv
                .wait_timeout_while(guard, CHECKPOINT_INTERVAL, |stopped| !*stopped)
                .unwrap_or_else(PoisonError::into_inner);
            if *guard {
                return;
            }
        }
        // 返回 (busy, WAL 中的帧数, 已写回的帧数)；PASSIVE 遇到读者时只写回能写的部分，下一轮继续
        match conn.query_row("PRAGMA wal_checkpoint(PASSIVE)", [], |_| Ok(())) {
            Ok(()) => {
                if let Report::Recovered { failures } = log.succeeded() {
                    tracing::info!(failures, "background WAL checkpoint recovered");
                }
            }
            Err(e) => {
                if let Report::Failed { failures } = log.failed() {
                    tracing::warn!(
                        error = %e,
                        failures,
                        "background WAL checkpoint failed (while it keeps failing, logged with backoff up to once a minute)"
                    );
                }
            }
        }
    }
}

impl Drop for Checkpointer {
    fn drop(&mut self) {
        let (lock, cv) = &*self.stop;
        *lock.lock().unwrap_or_else(PoisonError::into_inner) = true;
        cv.notify_all();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 连续失败时日志按 1、2、4 … 次的间隔记录，间隔至多 MAX_LOG_GAP；恢复时记录一次并重新开始。
    #[test]
    fn failure_logging_backs_off_and_reports_recovery() {
        let mut log = FailureLog::default();
        assert_eq!(log.succeeded(), Report::Quiet, "没有失败过");
        let logged: Vec<u64> = (0..600)
            .filter_map(|_| match log.failed() {
                Report::Failed { failures } => Some(failures),
                Report::Quiet => None,
                other => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(
            logged,
            [1, 2, 4, 8, 16, 32, 64, 128, 248, 368, 488],
            "间隔加倍，至多 {MAX_LOG_GAP} 次（约 60 s）"
        );
        assert_eq!(log.succeeded(), Report::Recovered { failures: 600 });
        assert_eq!(log.succeeded(), Report::Quiet);
        assert_eq!(log.failed(), Report::Failed { failures: 1 }, "重新开始");
        assert_eq!(log.failed(), Report::Failed { failures: 2 });
        assert_eq!(log.failed(), Report::Quiet);
    }
}
