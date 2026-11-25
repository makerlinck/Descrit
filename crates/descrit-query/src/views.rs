//! 读侧返回的视图数据，形状与契约一致，可以直接序列化为响应体。

use descrit_domain::{
    AssetFilter, AssetId, AssetOrigin, AssetStatus, CollectionId, CollectionKind, ItemStatus,
    JobError, JobId, JobKind, JobResult, JobStatus, MediaType, ResourceClass, ReviewState,
    SourceId, Timestamp,
};
use serde::Serialize;

/// 契约 `AssetSummary`。M1 尚无基准：review_state 恒为 empty，revision 与 issue_count 恒为 0。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AssetSummary {
    pub asset_id: AssetId,
    pub kind: &'static str,
    pub mime: MediaType,
    pub width: u32,
    pub height: u32,
    pub byte_size: u64,
    pub title: String,
    pub origin: AssetOrigin,
    pub status: AssetStatus,
    pub imported_at: Timestamp,
    pub trashed_at: Option<Timestamp>,
    pub review_state: ReviewState,
    pub revision: u64,
    pub issue_count: u64,
}

/// 契约 `AssetDetail`：AssetSummary 的全部字段，加上来源与所在的手动集合。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AssetDetail {
    #[serde(flatten)]
    pub summary: AssetSummary,
    pub sources: Vec<SourceView>,
    pub collections: Vec<CollectionRef>,
}

/// 契约 `Source`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceView {
    pub source_id: SourceId,
    pub importer: String,
    pub original_name: String,
    pub original_path: Option<String>,
    pub site: Option<String>,
    pub url: Option<String>,
    pub author: Option<String>,
    pub fetched_at: Timestamp,
}

/// 契约 `CollectionRef`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CollectionRef {
    pub collection_id: CollectionId,
    pub name: String,
}

/// 契约 `AssetPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct AssetPage {
    pub items: Vec<AssetSummary>,
    pub next_cursor: Option<String>,
    pub total: u64,
}

/// 契约 `LibraryStats`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct LibraryStats {
    pub active: u64,
    pub trashed: u64,
    pub by_review_state: ByReviewState,
    pub with_issues: u64,
    pub with_pending_proposals: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ByReviewState {
    pub empty: u64,
    pub draft: u64,
    pub derived: u64,
    pub sampled: u64,
    pub verified: u64,
}

/// 契约 `Collection`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CollectionView {
    pub collection_id: CollectionId,
    pub name: String,
    pub kind: CollectionKind,
    pub parent_id: Option<CollectionId>,
    pub filter: Option<AssetFilter>,
    pub asset_count: u64,
    pub created_at: Timestamp,
}

/// 契约 `JobProgress`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobProgress {
    pub done: u64,
    pub failed: u64,
    pub skipped: u64,
    pub total: Option<u64>,
}

/// 契约 `Job`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobView {
    pub job_id: JobId,
    pub kind: JobKind,
    pub subject: Option<String>,
    pub status: JobStatus,
    pub resource_class: ResourceClass,
    pub progress: JobProgress,
    pub queue_position: Option<u64>,
    pub eta_seconds: Option<f64>,
    pub error: Option<JobError>,
    pub first_item_error: Option<JobError>,
    /// 调用 retry 是否有意义（契约 `Job.retryable`）
    pub retryable: bool,
    pub result: Option<JobResult>,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
}

/// 契约 `JobPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobPage {
    pub items: Vec<JobView>,
    pub next_cursor: Option<String>,
}

/// 契约 `JobItem`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobItemView {
    pub item_key: String,
    pub label: String,
    pub status: ItemStatus,
    pub error: Option<JobError>,
    pub asset_id: Option<AssetId>,
}

/// 契约 `JobItemPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobItemPage {
    pub items: Vec<JobItemView>,
    pub next_cursor: Option<String>,
}
