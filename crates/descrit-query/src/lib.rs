//! Descrit 读侧：资源库筛选、计数与各种列表。直接查 SQLite，只读，返回视图数据。

mod annotation;
mod assets;
mod batches;
mod calls;
mod collections;
mod compare;
mod cursor;
mod datasets;
mod entities;
mod filter;
mod issues;
mod jobs;
mod references;
mod unify;
mod views;

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, TryLockError};

use descrit_domain::{AssetFilter, AssetSort};
use rusqlite::{Connection, OpenFlags};
use serde::Deserialize;

pub use annotation::{
    PROPOSAL_LIST_MAX, REVISION_PAGE_DEFAULT, REVISION_PAGE_MAX, TERM_PAGE_DEFAULT, TERM_PAGE_MAX,
    TERM_SUGGEST_MAX, TermListQuery, TermSort,
};
pub use batches::{BATCH_PAGE_DEFAULT, BATCH_PAGE_MAX, MEMBER_PAGE_DEFAULT, MEMBER_PAGE_MAX};
pub use calls::{
    CallPromptView, CallRecordView, CallSummaryList, CallSummaryView, JobItemCallList,
    JobItemCallState, JobItemCallStepView,
};
pub use compare::*;
pub use datasets::*;
pub use entities::{ENTITY_PAGE_DEFAULT, ENTITY_PAGE_MAX};
pub use issues::{ISSUE_PAGE_DEFAULT, ISSUE_PAGE_MAX};
pub use references::{
    REFERENCE_TERM_PAGE_DEFAULT, REFERENCE_TERM_PAGE_MAX, REFERENCE_TERM_SUGGEST_MAX,
};
pub use views::*;

#[derive(Debug, thiserror::Error)]
pub enum QueryError {
    /// 请求参数错误（例如游标与排序不匹配）
    #[error("{0}")]
    Invalid(String),
    /// 请求所指的对象不存在（404）
    #[error("{0}")]
    NotFound(String),
    /// 与当前状态冲突（409，例如没有更早的构建可以对比）
    #[error("{0}")]
    Conflict(String),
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
    /// 构建与运行的对比结果（`compare`）
    diffs: compare::DiffCache,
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
            diffs: compare::DiffCache::default(),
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
mod batch_tests;
#[cfg(test)]
mod issue_tests;
#[cfg(test)]
mod testing;
