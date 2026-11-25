//! 读侧返回的视图数据，形状与契约一致，可以直接序列化为响应体。

use descrit_domain::{
    AssetFilter, AssetId, AssetOrigin, AssetStatus, AutofillSettings, BaselineContent,
    CollectionId, CollectionKind, EntryOp, EntryResolution, ItemStatus, JobError, JobId, JobKind,
    JobResult, JobStatus, MediaType, NlVerdict, ProposalId, ProposalStatus, Rating, RatingScores,
    ReferenceSize, ResourceClass, ReviewState, RevisionAction, SourceId, TermCategory, TermId,
    TermTrait, Timestamp,
};
use serde::Serialize;

/// 契约 `AssetSummary`。问题队列在 M2b 实现，issue_count 恒为 0。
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
    pub protected: bool,
    pub revision: u64,
    pub rating: Option<Rating>,
    pub tag_count: u64,
    /// 基准 tags 的前 8 个（按基准顺序）
    pub tags_preview: Vec<String>,
    /// status=pending 的提议数
    pub pending_proposals: u64,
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
    /// draft 中 protected 的数量
    pub draft_protected: u64,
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

/// 契约 `TermBrief`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermBrief {
    pub term_id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
}

/// 契约 `Term`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermView {
    pub term_id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
    /// 按名称升序
    pub aliases: Vec<String>,
    /// 直接蕴含的词条
    pub implies: Vec<TermBrief>,
    /// 当前基准中含有该词条的资源数（含回收站）
    pub usage: u64,
}

/// 契约 `TermMatch`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermMatch {
    pub term_id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
    pub usage: u64,
    /// 通过别名命中时为该别名
    pub matched_alias: Option<String>,
}

/// 契约 `TermPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermPage {
    pub items: Vec<TermMatch>,
    pub next_cursor: Option<String>,
}

/// 契约 `TermResolution` 的一项。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermResolutionItem {
    /// 去掉首尾空白后的输入
    pub name: String,
    pub exact: Option<TermBrief>,
    pub alias_of: Option<TermBrief>,
    pub near: Vec<TermBrief>,
}

/// 契约 `Baseline`。`nl_language` 由传输层用 app 的 NL 语言检测补全。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BaselineView {
    pub asset_id: AssetId,
    pub revision: u64,
    pub review_state: ReviewState,
    pub protected: bool,
    pub reference_size: ReferenceSize,
    pub content: BaselineContent,
    /// content.tags 中每个词条的信息，顺序相同
    pub terms: Vec<TermBrief>,
    pub nl_language: Option<NlVerdict>,
    pub updated_at: Option<Timestamp>,
}

/// 契约 `RevisionSummary`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevisionSummary {
    pub revision: u64,
    pub action: RevisionAction,
    pub actor: String,
    pub review_state: ReviewState,
    pub protected: bool,
    pub proposal_ids: Vec<ProposalId>,
    pub tag_count: u64,
    pub item_count: u64,
    pub has_nl: bool,
    pub rating: Option<Rating>,
    pub created_at: Timestamp,
}

/// 契约 `RevisionPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevisionPage {
    pub items: Vec<RevisionSummary>,
    pub next_cursor: Option<String>,
}

/// 契约 `RevisionDetail`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RevisionDetail {
    pub revision: u64,
    pub action: RevisionAction,
    pub actor: String,
    pub review_state: ReviewState,
    pub protected: bool,
    pub proposal_ids: Vec<ProposalId>,
    pub created_at: Timestamp,
    pub content: BaselineContent,
    /// content.tags 中仍存在的词条的当前信息，顺序相同
    pub terms: Vec<TermBrief>,
}

/// 契约 `TagProposalEntry`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TagEntryView {
    pub key: String,
    pub op: EntryOp,
    pub tag: String,
    /// 读取时的词表分类；不在词表中为 unknown
    pub category: TermCategory,
    pub confidence: f64,
    pub resolution: EntryResolution,
}

/// 契约 `RatingProposalEntry`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RatingEntryView {
    pub key: String,
    pub op: EntryOp,
    pub rating: Rating,
    pub confidence: f64,
    pub resolution: EntryResolution,
}

/// 契约 `Proposal`（`TagsProposal` / `RatingProposal`）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ProposalView {
    Tags {
        proposal_id: ProposalId,
        asset_id: AssetId,
        provider: String,
        provider_version: String,
        status: ProposalStatus,
        base_revision: u64,
        entries: Vec<TagEntryView>,
        created_at: Timestamp,
    },
    Rating {
        proposal_id: ProposalId,
        asset_id: AssetId,
        provider: String,
        provider_version: String,
        status: ProposalStatus,
        base_revision: u64,
        entries: Vec<RatingEntryView>,
        scores: RatingScores,
        created_at: Timestamp,
    },
}

/// 契约 `ProposalList`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProposalList {
    pub items: Vec<ProposalView>,
}

/// 契约 `Settings`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SettingsView {
    pub autofill: AutofillSettings,
}
