//! 读侧返回的视图数据，形状与契约一致，可以直接序列化为响应体。

use descrit_domain::{
    AssetFilter, AssetId, AssetOrigin, AssetStatus, AutofillSettings, BaselineContent,
    BaselineItem, BatchId, BatchOutcome, BatchStatus, BatchVerdict, CollectionId, CollectionKind,
    EntityId, EntityKind, EntryOp, EntryResolution, EquivalenceGroupId, IssueId, IssueStatus,
    ItemQuery, ItemStatus, ItemsSignals, JobError, JobId, JobKind, JobResult, JobStatus, MediaType,
    NlGateSettings, NlLink, NlSignals, NlVerdict, Promotion, ProposalId, ProposalStatus, Rating,
    RatingScores, ReferenceCategory, ReferenceFormat, ReferenceSize, ReferenceTermId,
    RegionQueryHit, ResourceClass, ReviewState, RevisionAction, SourceId, TermCategory, TermId,
    TermTrait, Timestamp, VocabularyId,
};
use serde::Serialize;

/// 契约 `AssetSummary`。`issue_count` 为该资源 open 的问题数（`baselines.open_issues`）。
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
    pub deprecated: bool,
    pub localizable: bool,
}

/// 契约 `EntityRef`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityRef {
    pub entity_id: EntityId,
    pub kind: EntityKind,
    pub name: String,
}

/// 契约 `EntityListItem`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityListItem {
    pub entity_id: EntityId,
    pub kind: EntityKind,
    pub name: String,
    /// 身份词条，按名称升序
    pub terms: Vec<TermBrief>,
    pub intrinsic_count: u64,
    /// 当前基准中含有任一身份词条的 active 资源数
    pub asset_count: u64,
}

/// 契约 `Entity`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityView {
    pub entity_id: EntityId,
    pub kind: EntityKind,
    pub name: String,
    pub note: Option<String>,
    /// 身份词条，按名称升序
    pub terms: Vec<TermBrief>,
    /// 固有属性，按名称升序
    pub intrinsics: Vec<TermBrief>,
    pub asset_count: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 契约 `EntityPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EntityPage {
    pub items: Vec<EntityListItem>,
    pub next_cursor: Option<String>,
}

/// 问题的公共字段（契约四种 `*Issue` 共有的部分）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IssueCommon {
    pub issue_id: IssueId,
    pub status: IssueStatus,
    pub resolved_by: Option<descrit_domain::ResolvedBy>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    pub closed_at: Option<Timestamp>,
}

/// `PendingProposalsIssue.asset`：读取时的当前值。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IssueAsset {
    pub asset_id: AssetId,
    pub title: String,
    pub review_state: ReviewState,
    pub revision: u64,
    pub pending_proposals: u64,
}

/// 契约 `ReviewBatchRef`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewBatchRef {
    pub batch_id: BatchId,
    pub title: String,
    pub status: BatchStatus,
}

/// 契约 `ReviewBatch.verdicts`：抽中成员的结论计数（pending 含 excluded，三者之和为 sampled_count）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BatchVerdictCounts {
    pub pending: u64,
    pub pass: u64,
    pub fixed: u64,
}

/// 契约 `ReviewBatch.promotion`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct BatchPromotionCounts {
    pub promoted: u64,
    pub skipped: u64,
    pub revoked: u64,
    pub still_sampled: u64,
}

/// 契约 `ReviewBatch`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewBatchView {
    pub batch_id: BatchId,
    pub title: String,
    pub status: BatchStatus,
    pub sample_rate: f64,
    pub sample_seed: String,
    pub pass_threshold: f64,
    pub defect_threshold: f64,
    pub member_count: u64,
    pub sampled_count: u64,
    pub verdicts: BatchVerdictCounts,
    pub excluded: u64,
    pub pass_rate: Option<f64>,
    pub decidable: bool,
    pub outcome_if_decided: Option<BatchOutcome>,
    pub promotion: BatchPromotionCounts,
    pub defects: u64,
    pub defect_rate: Option<f64>,
    pub job_id: Option<JobId>,
    /// 本批次 open 的 batch_failed 或 batch_defects 问题
    pub issue_id: Option<IssueId>,
    pub created_at: Timestamp,
    pub decided_at: Option<Timestamp>,
    pub closed_at: Option<Timestamp>,
}

/// 契约 `ReviewBatchPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewBatchPage {
    pub items: Vec<ReviewBatchView>,
    pub next_cursor: Option<String>,
}

/// 契约 `ReviewBatchMember`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewBatchMemberView {
    pub asset_id: AssetId,
    /// 资源已清除时为空串
    pub title: String,
    /// 资源已从回收站清除：成员行只保留历史，同一文件再导入得到的资源不是本批次的成员
    pub purged: bool,
    pub sampled: bool,
    pub entry_revision: u64,
    pub entry_protected: bool,
    pub verdict: Option<BatchVerdict>,
    pub verdict_revision: Option<u64>,
    pub promotion: Option<Promotion>,
}

/// 契约 `ReviewBatchMemberPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReviewBatchMemberPage {
    pub items: Vec<ReviewBatchMemberView>,
    pub next_cursor: Option<String>,
}

/// 契约 `ReviewBatchPreview.skipped`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize)]
pub struct PreviewSkipped {
    pub state: u64,
    pub in_open_batch: u64,
    pub inactive: u64,
}

/// 契约 `ReviewBatchPreview`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
pub struct ReviewBatchPreview {
    pub eligible: u64,
    pub skipped: PreviewSkipped,
    pub sample_count: u64,
}

/// 契约 `Issue`（按 kind 区分的四种形状）。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum IssueView {
    PendingProposals {
        #[serde(flatten)]
        common: IssueCommon,
        asset: IssueAsset,
    },
    UnknownTerms {
        #[serde(flatten)]
        common: IssueCommon,
        term: TermBrief,
        /// 读取时的 usage
        usage: u64,
    },
    BatchFailed {
        #[serde(flatten)]
        common: IssueCommon,
        batch: ReviewBatchRef,
        /// 决定时的合格率（打开时的快照）
        pass_rate: f64,
        pass_threshold: f64,
    },
    BatchDefects {
        #[serde(flatten)]
        common: IssueCommon,
        batch: ReviewBatchRef,
        defects: u64,
        promoted: u64,
        defect_rate: f64,
        defect_threshold: f64,
    },
    PatchStale {
        #[serde(flatten)]
        common: IssueCommon,
        dataset: crate::DatasetRef,
        target: crate::TargetRef,
        asset: crate::PatchAssetRef,
        run: crate::PatchRunRef,
    },
}

impl IssueView {
    pub fn common(&self) -> &IssueCommon {
        match self {
            Self::PendingProposals { common, .. }
            | Self::UnknownTerms { common, .. }
            | Self::BatchFailed { common, .. }
            | Self::BatchDefects { common, .. }
            | Self::PatchStale { common, .. } => common,
        }
    }
}

/// 契约 `IssuePage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct IssuePage {
    pub items: Vec<IssueView>,
    pub next_cursor: Option<String>,
}

/// 契约 `IssueKindCounts`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IssueKindCounts {
    pub pending_proposals: u64,
    pub unknown_terms: u64,
    pub batch_failed: u64,
    pub batch_defects: u64,
    pub patch_stale: u64,
}

impl IssueKindCounts {
    pub(crate) fn slot(&mut self, kind: descrit_domain::IssueKind) -> &mut u64 {
        use descrit_domain::IssueKind::*;
        match kind {
            PendingProposals => &mut self.pending_proposals,
            UnknownTerms => &mut self.unknown_terms,
            BatchFailed => &mut self.batch_failed,
            BatchDefects => &mut self.batch_defects,
            PatchStale => &mut self.patch_stale,
        }
    }
}

/// 契约 `IssueStats`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct IssueStats {
    /// 全部类型 open 的问题数（顶栏与导航）
    pub open: u64,
    pub open_by_kind: IssueKindCounts,
    pub dismissed_by_kind: IssueKindCounts,
}

/// 契约 `Term`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermView {
    pub term_id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
    pub deprecated: bool,
    pub replaced_by: Option<TermBrief>,
    /// 按名称升序
    pub aliases: Vec<String>,
    /// 直接蕴含的词条
    pub implies: Vec<TermBrief>,
    /// 直接蕴含本词条的词条
    pub implied_by: Vec<TermBrief>,
    pub mirror_of: Option<TermBrief>,
    pub entity: Option<EntityRef>,
    pub equivalence: Option<EquivalenceGroupView>,
    /// 当前基准中含有该词条的资源数（含回收站）
    pub usage: u64,
    /// 可定位（画面中能框出来的东西）
    pub localizable: bool,
    /// localizable 是否由人设置
    pub localizable_manual: bool,
}

/// 契约 `TermMatch`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermMatch {
    pub term_id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
    pub deprecated: bool,
    pub localizable: bool,
    pub entity: Option<EntityRef>,
    pub usage: u64,
    /// 通过别名命中时为该别名
    pub matched_alias: Option<String>,
    /// 通过等价的参考词条命中时为该参考词条的名称
    pub matched_equivalent: Option<String>,
    /// 词条所在的等价组；不在任何组中时为 None
    pub equivalence_group_id: Option<EquivalenceGroupId>,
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
    /// 已启用参考词库中同名、且与这个资源库词条等价的参考词条（按 priority 取第一个）
    pub equivalent_of: Option<TermBrief>,
    /// 已启用参考词库中同名的参考词条（映射为 exclude 的不含），按 priority
    pub references: Vec<ReferenceTermRef>,
    pub near: Vec<TermBrief>,
}

/// 契约 `BaselineReviewBatch`：与资源当前相关的抽检批次。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BaselineReviewBatch {
    pub batch_id: BatchId,
    pub title: String,
    pub status: BatchStatus,
    pub sampled: bool,
    pub verdict: Option<BatchVerdict>,
    pub entry_revision: u64,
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
    /// 与该资源当前相关的抽检批次
    pub review_batch: Option<BaselineReviewBatch>,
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
    /// 读取时：资源库词条的分类；不是资源库词条时为提供方参考词库中映射后的分类；都没有时为 unknown
    pub category: TermCategory,
    /// tag 是否已是资源库词条
    pub in_library: bool,
    /// 没有校准过的置信度时为 None（LLM 的分歧）
    pub confidence: Option<f64>,
    /// 提供方给出的理由（LLM 的分歧）；WD14 为 None
    pub reason: Option<String>,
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

/// 契约 `NlProposalEntry`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct NlEntryView {
    pub key: String,
    pub op: EntryOp,
    pub nl: String,
    /// 区间相对于本条目的 nl
    pub nl_links: Vec<NlLink>,
    pub resolution: EntryResolution,
}

/// 契约 `ItemProposalEntry`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ItemEntryView {
    pub key: String,
    pub op: EntryOp,
    pub item: BaselineItem,
    pub query: ItemQuery,
    /// 提供方没有校准过的置信度时为 None
    pub score: Option<f64>,
    /// 并入这个条目的其它查询
    pub also_matched: Vec<RegionQueryHit>,
    /// 与这个条目高度重叠、但没有合并的查询的文字
    pub overlaps: Vec<String>,
    pub resolution: EntryResolution,
}

/// 契约 `Proposal`（`TagsProposal` / `RatingProposal` / `NlProposal` / `ItemsProposal`）。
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
    Nl {
        proposal_id: ProposalId,
        asset_id: AssetId,
        provider: String,
        provider_version: String,
        status: ProposalStatus,
        base_revision: u64,
        entries: Vec<NlEntryView>,
        signals: NlSignals,
        /// 生成这条提议所用的提示词
        #[serde(skip_serializing_if = "Option::is_none")]
        prompt: Option<PromptUseView>,
        created_at: Timestamp,
    },
    Items {
        proposal_id: ProposalId,
        asset_id: AssetId,
        provider: String,
        provider_version: String,
        status: ProposalStatus,
        base_revision: u64,
        entries: Vec<ItemEntryView>,
        signals: ItemsSignals,
        created_at: Timestamp,
    },
}

/// 契约 `PromptUse`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PromptUseView {
    pub preset: descrit_domain::prompt::PresetId,
    /// 预设现在的名称；预设已被删除时为 None
    pub name: Option<String>,
    pub version: u32,
    pub sha256: String,
    pub prompt_version: String,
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
    pub nl_gate: NlGateSettings,
}

// ---------- 参考词库与等价（M2b） ----------

/// 契约 `ReferenceVocabulary.origin`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct VocabularyOriginView {
    pub kind: &'static str,
    pub model_id: Option<String>,
    pub file_name: Option<String>,
    pub format: Option<ReferenceFormat>,
}

/// 契约 `ReferenceVocabulary.source_categories` 的一项。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SourceCategoryView {
    pub value: String,
    pub count: u64,
    pub maps_to: ReferenceCategory,
}

/// 契约 `ReferenceVocabulary`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceVocabularyView {
    pub vocabulary_id: VocabularyId,
    pub name: String,
    pub origin: VocabularyOriginView,
    pub enabled: bool,
    pub priority: u32,
    pub term_count: u64,
    /// 来源分类（十进制整数按数值在前）及其词条数与映射
    pub source_categories: Vec<SourceCategoryView>,
    pub note: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 契约 `ReferenceVocabularyList`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceVocabularyList {
    pub items: Vec<ReferenceVocabularyView>,
}

/// 契约 `ReferenceTermMatch`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceTermMatch {
    pub reference_term_id: ReferenceTermId,
    pub vocabulary_id: VocabularyId,
    pub vocabulary_name: String,
    pub name: String,
    /// 映射后的分类（映射为 exclude 的词条不返回）
    pub category: TermCategory,
    pub count: Option<u64>,
    /// 同名、以它为别名、或与它等价的资源库词条
    pub library_term: Option<TermBrief>,
}

/// 契约 `ReferenceTermPage`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceTermPage {
    pub items: Vec<ReferenceTermMatch>,
    pub next_cursor: Option<String>,
}

/// 契约 `ReferenceTermRef`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ReferenceTermRef {
    pub reference_term_id: ReferenceTermId,
    pub vocabulary_id: VocabularyId,
    pub vocabulary_name: String,
    pub name: String,
    pub category: ReferenceCategory,
}

/// 契约 `EquivalenceMember`。
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum EquivalenceMemberView {
    Library { term: TermBrief, usage: u64 },
    Reference { reference_term: ReferenceTermRef },
}

/// 契约 `EquivalenceGroup`：资源库成员在前（按名称），参考成员在后（按参考词库的 priority）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct EquivalenceGroupView {
    pub group_id: EquivalenceGroupId,
    pub members: Vec<EquivalenceMemberView>,
}

/// 契约 `TermUnifyPreview.rewrites[]`：回收站中的单独计数，其余按当前审核状态拆分（五者之和为 total）。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct UnifyRewriteView {
    pub term: TermBrief,
    pub total: u64,
    pub trashed: u64,
    pub draft: u64,
    pub derived: u64,
    pub sampled: u64,
    pub verified: u64,
}

/// 契约 `TermUnifyPreview`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TermUnifyPreviewView {
    pub group: EquivalenceGroupView,
    pub representative: TermBrief,
    /// 组中其它资源库词条，按名称
    pub rewrites: Vec<UnifyRewriteView>,
    /// 将被改写的基准数（一个基准含多个成员时只计一次）
    pub total: u64,
    /// 其中是 open 批次成员的资源数
    pub open_batch_members: u64,
}
