//! Descrit 读侧：资源库筛选、计数与各种列表。直接查 SQLite，只读，返回视图数据。

mod annotation;
mod assets;
mod collections;
mod cursor;
mod filter;
mod jobs;
mod views;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, TryLockError};

use descrit_domain::{AssetFilter, AssetSort};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

pub use annotation::{
    PROPOSAL_LIST_MAX, REVISION_PAGE_DEFAULT, REVISION_PAGE_MAX, TERM_PAGE_DEFAULT, TERM_PAGE_MAX,
    TERM_SUGGEST_MAX,
};
pub use views::*;

#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    /// 请求参数错误（例如游标与排序不匹配）
    #[error("{0}")]
    Invalid(String),
    #[error("database error: {0}")]
    Db(#[from] rusqlite::Error),
    #[error("invalid stored data: {0}")]
    Data(String),
}

pub type QueryResult<T> = Result<T, QueryError>;

pub const ASSET_PAGE_DEFAULT: u32 = 200;
pub const ASSET_PAGE_MAX: u32 = 500;

/// 契约 `AssetQuery`。
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetQuery {
    pub filter: AssetFilter,
    #[serde(default)]
    pub sort: AssetSort,
    #[serde(default)]
    pub cursor: Option<String>,
    #[serde(default)]
    pub limit: Option<u32>,
}

/// 只读连接池（WAL 下读不阻塞写）。
pub struct Queries {
    conns: Vec<Mutex<Connection>>,
    next: AtomicUsize,
}

impl Queries {
    /// 打开 `size` 个只读连接。数据库必须已由存储层创建。
    pub fn open(db_path: &Path, size: usize) -> QueryResult<Self> {
        let mut conns = Vec::with_capacity(size.max(1));
        for _ in 0..size.max(1) {
            let conn = Connection::open_with_flags(
                db_path,
                OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
            )?;
            conn.busy_timeout(std::time::Duration::from_secs(5))?;
            conns.push(Mutex::new(conn));
        }
        Ok(Self {
            conns,
            next: AtomicUsize::new(0),
        })
    }

    /// 在一个只读连接上执行查询：先尝试空闲的连接，都忙时按轮转等待。
    fn with<R>(&self, f: impl FnOnce(&Connection) -> QueryResult<R>) -> QueryResult<R> {
        // 只读连接不持有事务：查询中 panic 后锁被标记为 poisoned 时直接恢复使用
        for conn in &self.conns {
            match conn.try_lock() {
                Ok(guard) => return f(&guard),
                Err(TryLockError::Poisoned(p)) => {
                    conn.clear_poison();
                    return f(&p.into_inner());
                }
                Err(TryLockError::WouldBlock) => {}
            }
        }
        let i = self.next.fetch_add(1, Ordering::Relaxed) % self.conns.len();
        let guard = self.conns[i].lock().unwrap_or_else(|p| {
            self.conns[i].clear_poison();
            p.into_inner()
        });
        f(&guard)
    }
}

fn data_err(e: impl std::fmt::Display) -> QueryError {
    QueryError::Data(e.to_string())
}

#[cfg(test)]
mod testing;
