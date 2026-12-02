//! Descrit 领域层：实体、值对象与不变量。不做 IO，不用 async。

mod acquire;
mod annotate;
mod asset;
mod baseline;
mod calls;
mod collection;
pub mod compile;
mod dataset;
mod download;
mod entity;
mod equivalence;
mod export;
mod gate;
mod id;
mod issue;
mod job;
mod localizable;
mod nl_links;
pub mod prompt;
mod proposal;
mod provider;
mod region;
mod remote;
mod review_batch;
mod term;
mod time;
mod vocabulary;

pub use acquire::*;
pub use annotate::*;
pub use asset::*;
pub use baseline::*;
pub use calls::*;
pub use collection::*;
pub use dataset::*;
pub use download::*;
pub use entity::*;
pub use equivalence::*;
pub use export::*;
pub use gate::*;
pub use id::*;
pub use issue::*;
pub use job::*;
pub use localizable::*;
pub use nl_links::*;
pub use proposal::*;
pub use provider::*;
pub use region::*;
pub use remote::*;
pub use review_batch::*;
pub use term::*;
pub use time::*;
pub use vocabulary::*;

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
