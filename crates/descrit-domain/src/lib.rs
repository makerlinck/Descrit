//! Descrit 领域层：实体、值对象与不变量。不做 IO，不用 async。

mod annotate;
mod asset;
mod baseline;
mod collection;
mod id;
mod job;
mod proposal;
mod term;
mod time;

pub use annotate::*;
pub use asset::*;
pub use baseline::*;
pub use collection::*;
pub use id::*;
pub use job::*;
pub use proposal::*;
pub use term::*;
pub use time::*;

/// `Selection.ids` 的上限，也是 `Meta.limits.max_selection_ids`。
pub const MAX_SELECTION_IDS: usize = 10_000;

/// `AssetsChangedEvent.asset_ids` 的上限；超过时发送空数组，客户端整体刷新。
pub const MAX_EVENT_ASSET_IDS: usize = 1_000;

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum DomainError {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    /// 请求中某个字段不合法；`path` 指向该字段（如 `content.items[2].bbox`）
    #[error("{path}: {message}")]
    InvalidAt { path: String, message: String },
}
