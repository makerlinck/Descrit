//! 端口：应用层需要的外部能力，由适配器实现。

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use std::collections::BTreeMap;

use descrit_domain::{
    Asset, AssetId, AssetStatus, BaselineContent, BatchId, BatchStatus, BatchVerdict, CategoryMap,
    Collection, CollectionId, Deprecation, EntityId, EntityKind, EquivalenceGroupId, ErrorCode,
    Issue, IssueId, IssueKind, IssueStatus, IssueSubject, ItemResult, ItemStatus, Job, JobId,
    JobItem, JobStatus, MediaType, Promotion, Proposal, ProposalId, ProposalKind, Rating,
    ReferenceSize, ReferenceTermId, ReviewState, RevisionAction, Source, TermCategory, TermId,
    TermTrait, Timestamp, UploadSession, UploadSessionId, VerdictCounts, VocabularyId,
    VocabularyOrigin,
};

use crate::Event;

#[derive(Debug, Clone, thiserror::Error)]
#[error("storage error: {0}")]
pub struct StoreError(pub String);

pub type StoreResult<T> = Result<T, StoreError>;

/// 存储端口：一个用例对应一个事务。
pub trait Store: Send + Sync {
    /// 开始写事务。未调用 [`Tx::commit`] 就丢弃时回滚。
    fn begin(&self) -> StoreResult<Box<dyn Tx + '_>>;

    /// 把调用记录编码为保存的形式（压缩等）。在写事务之外调用，不访问数据库。
    fn encode_call(&self, record: &descrit_domain::CallRecord) -> StoreResult<EncodedCall>;
}

/// 编码好的调用记录（[`Store::encode_call`]）：摘要与保存的正文（格式由存储决定）。
#[derive(Clone, Debug)]
pub struct EncodedCall {
    pub summary: descrit_domain::CallSummary,
    pub body: Vec<u8>,
}

/// 词条（存储行）。
#[derive(Clone, Debug, PartialEq)]
pub struct TermRecord {
    pub id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
    pub deprecated: bool,
    /// 弃用后的替代词条（只在已弃用时有值；替代词条本身不是已弃用的）
    pub replaced_by: Option<TermId>,
    /// 左右镜像（对称：B 的镜像也是 A）
    pub mirror_of: Option<TermId>,
    /// 本词条是其身份词条的实体
    pub entity: Option<EntityId>,
    /// 可定位（画面中能框出来的东西）：人工设置的值，或默认规则的结果
    pub localizable: bool,
    /// localizable 是否由人设置（不随默认规则变化）
    pub localizable_manual: bool,
}

impl TermRecord {
    pub fn deprecation(&self) -> Deprecation {
        Deprecation {
            deprecated: self.deprecated,
            replaced_by: self.replaced_by,
        }
    }
}

/// 资源的当前基准行（每个资源在导入时建一行）。
#[derive(Clone, Debug, PartialEq)]
pub struct BaselineRecord {
    pub asset_id: AssetId,
    pub status: AssetStatus,
    /// 资源 EXIF 方向校正后的宽高
    pub reference_size: ReferenceSize,
    pub revision: u64,
    pub review_state: ReviewState,
    pub protected: bool,
    pub content_hash: String,
    /// 从未提交过时为 None
    pub updated_at: Option<Timestamp>,
    /// 资源作为成员所在的 open 抽检批次（同一时间至多一个；由成员行与批次状态得出，不单独存储）
    pub open_batch: Option<BatchId>,
    /// 使它升为 sampled 的批次（只在 sampled 时有值）
    pub review_batch: Option<BatchId>,
}

/// 只改状态、不改内容的写入（批次的升级与撤销）。
#[derive(Clone, Debug, PartialEq)]
pub struct BaselineState {
    pub asset_id: AssetId,
    pub revision: u64,
    pub review_state: ReviewState,
    pub protected: bool,
    /// 使它升为 sampled 的批次（不是 sampled 时为 None）
    pub review_batch: Option<BatchId>,
    pub updated_at: Timestamp,
}

/// 写入新修订后的基准行与投影。`term_ids` 与 `content.tags` 一一对应，`item_terms[i]` 与
/// `content.items[i].terms` 一一对应（内容已规范化，名称都是词条名）。
#[derive(Clone, Debug, PartialEq)]
pub struct BaselineWrite {
    pub asset_id: AssetId,
    pub revision: u64,
    pub review_state: ReviewState,
    pub protected: bool,
    pub content_hash: String,
    pub content: BaselineContent,
    pub term_ids: Vec<TermId>,
    pub item_terms: Vec<Vec<TermId>>,
    pub updated_at: Timestamp,
}

/// 修订历史中的一条。
#[derive(Clone, Debug, PartialEq)]
pub struct RevisionRecord {
    pub asset_id: AssetId,
    pub revision: u64,
    pub content_hash: String,
    pub review_state: ReviewState,
    pub protected: bool,
    pub action: RevisionAction,
    /// `human` 或提供方 id
    pub actor: String,
    /// 本次修订中被接受（或自动填入）条目所属的提议
    pub proposal_ids: Vec<ProposalId>,
    pub tag_count: u64,
    pub item_count: u64,
    pub has_nl: bool,
    pub rating: Option<Rating>,
    pub created_at: Timestamp,
}

/// 参考词库（存储行）。
#[derive(Clone, Debug, PartialEq)]
pub struct ReferenceVocabularyRecord {
    pub id: VocabularyId,
    pub name: String,
    pub origin: VocabularyOrigin,
    pub enabled: bool,
    /// 用户排定的顺序：0 最优先，全部参考词库为 0..n-1 各一个
    pub priority: u32,
    pub category_map: CategoryMap,
    /// 模型标签表文件的 sha256（origin = model），变化时按名称更新
    pub tags_sha256: Option<String>,
    /// verbatim 名单的名称（如 `wd14-kaomoji`）：从它新建资源库词条时带 verbatim 特征
    pub verbatim_list: Option<String>,
    pub note: Option<String>,
    pub term_count: u64,
    /// 来源分类 → 词条数
    pub source_counts: BTreeMap<String, u64>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 要写入的参考词条（名称已清理、已去重）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceTermInput {
    pub name: String,
    /// 原样的来源分类，没有时为空串
    pub source_category: String,
    pub count: Option<u64>,
}

/// 参考词条（存储行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReferenceTermRecord {
    pub id: ReferenceTermId,
    pub vocabulary: VocabularyId,
    pub name: String,
    pub source_category: String,
    pub count: Option<u64>,
}

/// 实体（存储行；身份词条是 `terms.entity_id` 指向它的词条，固有属性另存）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EntityRecord {
    pub id: EntityId,
    pub kind: EntityKind,
    pub name: String,
    pub note: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 抽检批次的计数。由存储层随成员行、基准的 `review_batch_id` 与资源状态的变化维护（SQLite 的触发器；内存实现
/// 按同样的定义计算），调用方从不写入，读取批次时不扫描成员。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatchCounters {
    pub members: u64,
    pub sampled: u64,
    /// 抽中、结论为 pending（含 excluded）
    pub pending: u64,
    pub pass: u64,
    pub fixed: u64,
    /// 抽中、结论为 pending、且资源已不是 active（或已清除）
    pub excluded: u64,
    /// 升为 sampled 的成员（promotion 为 promoted 或之后被撤销的 revoked）
    pub promoted: u64,
    pub skipped: u64,
    /// 撤销时回到 draft 的成员
    pub revoked: u64,
    /// 当前仍因本批次处于 sampled 的资源（`baselines.review_batch_id`）
    pub still_sampled: u64,
    /// 事后缺陷（每个成员至多一次）
    pub defects: u64,
}

impl BatchCounters {
    pub fn verdicts(&self) -> VerdictCounts {
        VerdictCounts {
            sampled: self.sampled,
            pending: self.pending,
            pass: self.pass,
            fixed: self.fixed,
            excluded: self.excluded,
        }
    }
}

/// 抽检批次（存储行）。
#[derive(Clone, Debug, PartialEq)]
pub struct ReviewBatchRecord {
    pub id: BatchId,
    pub title: String,
    pub sample_rate: f64,
    pub sample_seed: String,
    pub pass_threshold: f64,
    pub defect_threshold: f64,
    pub status: BatchStatus,
    /// 只读：写入时忽略（见 [`BatchCounters`]）
    pub counts: BatchCounters,
    /// 决定时的 excluded（契约：决定后 verdicts、excluded 与 pass_rate 冻结）。决定时由用例写入，恰好在
    /// `decided_at` 有值时有值，不超过 pending（SQLite 的 CHECK）。结论只在 open 批次中记录，所以决定后
    /// pending / pass / fixed 本来就不再变化，冻结只需要这一列；计数列 `excluded` 照常随回收站维护（启动检查核对）。
    pub decided_excluded: Option<u64>,
    /// 最近一次升级或撤销任务
    pub job_id: Option<JobId>,
    pub created_at: Timestamp,
    pub decided_at: Option<Timestamp>,
    /// 取消或撤销的时间
    pub closed_at: Option<Timestamp>,
}

impl ReviewBatchRecord {
    /// 契约 `ReviewBatch` 展示的结论计数：决定后 excluded 取决定时的值（于是 pass_rate 同样冻结）。
    pub fn shown_verdicts(&self) -> VerdictCounts {
        VerdictCounts {
            excluded: self.decided_excluded.unwrap_or(self.counts.excluded),
            ..self.counts.verdicts()
        }
    }
}

/// 抽检批次的成员（存储行）。资源被清除后成员行保留。
#[derive(Clone, Debug, PartialEq)]
pub struct BatchMemberRecord {
    pub batch: BatchId,
    pub asset: AssetId,
    /// 入批修订（统一词条记录会更新它）
    pub entry_revision: u64,
    /// 入批修订的 content_hash
    pub entry_hash: String,
    /// 入批时是否为 protected 的 draft（撤销时恢复）
    pub entry_protected: bool,
    pub sampled: bool,
    /// sha256(sample_seed ‖ asset_id) 升序的名次，从 0 开始
    pub sample_rank: u64,
    /// 抽中成员的结论；未抽中的为 None
    pub verdict: Option<BatchVerdict>,
    /// 记录结论的那次提交之后的修订
    pub verdict_revision: Option<u64>,
    /// 未抽中成员在批次通过后的结果
    pub promotion: Option<Promotion>,
    /// 事后缺陷（每个成员至多一次）
    pub defect: bool,
    /// 资源已被清除，成员行脱离资源（由存储层在删除资源时设置，`insert_batch_members` 与 `update_batch_member`
    /// 不写入它）：同一个文件再导入得到同一个 asset_id，脱离的行不是它的成员关系——不占 open 批次的名额、不记录
    /// 结论与缺陷、不升级（升级任务只能记为 skipped），只按清除时的样子留在批次的计数中（抽中、pending 的计入
    /// excluded）。新成员不能是脱离的
    pub detached: bool,
}

/// 入批时要看的资源与基准（`Tx::entry_candidates`）。
#[derive(Clone, Debug, PartialEq)]
pub struct EntryCandidate {
    pub asset_id: AssetId,
    pub status: AssetStatus,
    pub review_state: ReviewState,
    pub revision: u64,
    pub content_hash: String,
    pub protected: bool,
    pub open_batch: Option<BatchId>,
}

/// 批次任务要处理的成员（`Tx::batch_task_members`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MemberSet {
    /// 未抽中、还没有升级结果的成员（升级任务）
    Unpromoted,
    /// 升级过、还没有撤销的成员（撤销任务）
    Promoted,
}

/// 等价组的成员：资源库词条或参考词条。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum MemberRef {
    Library(TermId),
    Reference(ReferenceTermId),
}

/// 事务句柄，包含全部仓储操作。按「资源」「集合」「任务」「上传」「词表」「参考词库」「等价」「实体」「问题」
/// 「抽检批次」「基准」「提议」「设置」分段；M3 的数据集、构建与产物在 [`crate::DatasetTx`] 中。
pub trait Tx: crate::DatasetTx {
    fn commit(self: Box<Self>) -> StoreResult<()>;

    // ---------- 资源与来源 ----------
    fn asset_status(&mut self, id: &AssetId) -> StoreResult<Option<AssetStatus>>;
    /// 插入资源；已存在时返回 false，不做修改。
    fn insert_asset(&mut self, asset: &Asset) -> StoreResult<bool>;
    fn insert_source(&mut self, source: &Source) -> StoreResult<()>;
    /// 返回资源是否存在。
    fn set_asset_title(&mut self, id: &AssetId, title: &str) -> StoreResult<bool>;
    /// 把 `ids` 中状态为 `from` 的资源改为 `to`，返回实际修改的资源。
    fn set_asset_status(
        &mut self,
        ids: &[AssetId],
        from: AssetStatus,
        to: AssetStatus,
        at: Timestamp,
    ) -> StoreResult<Vec<AssetId>>;
    /// 回收站中的资源及其标题。
    fn trashed_assets(&mut self) -> StoreResult<Vec<(AssetId, String)>>;
    /// 清除资源：删除资源行、来源记录、集合与数据集的成员关系、基准与投影、修订、提议，减少相关词条的 usage，
    /// 最后删除不再被引用的 blob（快照条目引用的冻结文档保留）。抽检批次的成员行保留并脱离资源
    /// （`BatchMemberRecord::detached`），快照条目保留并标为已清除。
    fn delete_asset(&mut self, id: &AssetId) -> StoreResult<()>;
    /// 资源的媒体格式与状态；不存在时为 None。
    fn asset_media(&mut self, id: &AssetId) -> StoreResult<Option<(MediaType, AssetStatus)>>;
    /// `ids` 中 active 资源的标题，保持给定顺序；不存在或不是 active 的跳过。
    fn active_asset_titles(&mut self, ids: &[AssetId]) -> StoreResult<Vec<(AssetId, String)>>;

    // ---------- 集合 ----------
    fn collection(&mut self, id: CollectionId) -> StoreResult<Option<Collection>>;
    /// 是否存在智能集合（基准变化可能改变它们的计数）。
    fn has_smart_collections(&mut self) -> StoreResult<bool>;
    fn collection_parents(&mut self) -> StoreResult<HashMap<CollectionId, Option<CollectionId>>>;
    fn insert_collection(&mut self, collection: &Collection) -> StoreResult<()>;
    fn update_collection(&mut self, collection: &Collection) -> StoreResult<()>;
    /// 删除集合及其全部子集合（含成员关系）。
    fn delete_collection(&mut self, id: CollectionId) -> StoreResult<()>;
    /// 返回新加入的数量；已在集合中或不存在的资源不计。
    fn add_members(
        &mut self,
        id: CollectionId,
        assets: &[AssetId],
        at: Timestamp,
    ) -> StoreResult<Vec<AssetId>>;
    /// 返回实际移除的资源。
    fn remove_members(&mut self, id: CollectionId, assets: &[AssetId])
    -> StoreResult<Vec<AssetId>>;

    // ---------- 任务 ----------
    fn insert_job(&mut self, job: &Job) -> StoreResult<()>;
    fn job(&mut self, id: JobId) -> StoreResult<Option<Job>>;
    fn update_job(&mut self, job: &Job) -> StoreResult<()>;
    fn jobs_with_status(&mut self, status: JobStatus) -> StoreResult<Vec<Job>>;
    /// 可以执行的 queued 任务（held 的除外），按创建顺序。
    fn runnable_jobs(&mut self) -> StoreResult<Vec<Job>>;
    /// 删除任务记录及其任务项、上传会话。
    fn delete_job(&mut self, id: JobId) -> StoreResult<()>;
    /// 追加任务项（key 重复的忽略），返回实际插入的数量。
    fn insert_items(&mut self, job: JobId, items: &[JobItem]) -> StoreResult<u64>;
    /// 按插入顺序的第一个 pending 项。
    fn next_pending_item(&mut self, job: JobId) -> StoreResult<Option<JobItem>>;
    fn set_item_result(&mut self, job: JobId, key: &str, result: &ItemResult) -> StoreResult<()>;
    /// 可重试的失败项改回 pending，返回数量；不可重试的失败（`descrit_domain::item_error_retryable`，
    /// 按任务类型判断）保持 failed。
    fn reset_failed_items(&mut self, job: JobId) -> StoreResult<u64>;
    /// 全部任务项的 key、状态与错误码。
    fn item_states(&mut self, job: JobId) -> StoreResult<Vec<ItemState>>;
    /// pending 项改为 skipped，返回数量。
    fn skip_pending_items(&mut self, job: JobId) -> StoreResult<u64>;
    /// skipped 项改回 pending，返回数量（被取消的 compile / export 任务重试时继续处理剩余的项）。
    fn reset_skipped_items(&mut self, job: JobId) -> StoreResult<u64>;
    /// 已完成（done）的一项改回 pending（清掉它的结果），返回是否改了（jsonl 导出的其它项重新执行时，metadata.jsonl
    /// 也要重写）。
    fn reset_done_item(&mut self, job: JobId, key: &str) -> StoreResult<bool>;
    fn item_count(&mut self, job: JobId) -> StoreResult<u64>;
    /// 按插入顺序的前 `limit` 个 pending 项。
    fn next_pending_items(&mut self, job: JobId, limit: usize) -> StoreResult<Vec<JobItem>>;

    // ---------- 上传会话 ----------
    fn insert_upload(&mut self, session: &UploadSession) -> StoreResult<()>;
    fn upload(&mut self, id: UploadSessionId) -> StoreResult<Option<UploadSession>>;
    fn update_upload(&mut self, session: &UploadSession) -> StoreResult<()>;
    fn open_uploads(&mut self) -> StoreResult<Vec<UploadSession>>;

    // ---------- 词表 ----------
    fn term(&mut self, id: TermId) -> StoreResult<Option<TermRecord>>;
    /// 词条名与 `name` 完全相同的词条。
    fn term_by_name(&mut self, name: &str) -> StoreResult<Option<TermRecord>>;
    /// 以 `alias` 为别名的词条。
    fn term_by_alias(&mut self, alias: &str) -> StoreResult<Option<TermRecord>>;
    /// 词条名或某个别名的近似键等于 `key` 的词条，以及命中的别名（通过词条名命中时为 None）。
    fn terms_by_near_key(&mut self, key: &str) -> StoreResult<Vec<(TermRecord, Option<String>)>>;
    /// 新建词条；localizable 取默认规则（`descrit_domain::default_localizable`）的结果。
    fn insert_term(
        &mut self,
        name: &str,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<TermId>;
    /// 修改分类与特征；不是人工设置的 localizable 按默认规则重算。
    fn update_term(
        &mut self,
        id: TermId,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<()>;
    /// 设置可定位：`Some(v)` 为人工设置；None 回到默认规则（按当前分类与特征重算）。
    fn set_term_localizable(&mut self, id: TermId, value: Option<bool>) -> StoreResult<()>;
    /// 词条的别名，按名称升序。
    fn term_aliases(&mut self, id: TermId) -> StoreResult<Vec<String>>;
    fn insert_alias(&mut self, alias: &str, term: TermId) -> StoreResult<()>;
    /// 删除 `term` 的别名 `alias`；不存在时返回 false。
    fn delete_alias(&mut self, alias: &str, term: TermId) -> StoreResult<bool>;
    /// 整体替换直接蕴含关系。
    fn set_implications(&mut self, term: TermId, implied: &[TermId]) -> StoreResult<()>;
    /// 词条直接蕴含的词条，按 term_id 升序。
    fn implied_terms(&mut self, term: TermId) -> StoreResult<Vec<TermId>>;
    /// 设置弃用与替代。替代词条不存在、是自身，或没有弃用却有替代时为存储错误（外键与 CHECK）。
    fn set_term_deprecation(&mut self, id: TermId, deprecation: Deprecation) -> StoreResult<()>;
    /// 以 `id` 为替代词条的词条，按 term_id 升序。
    fn terms_replaced_by(&mut self, id: TermId) -> StoreResult<Vec<TermId>>;
    /// 设置一方的镜像（对称由调用方维护）。目标不存在、是自身，或已是别的词条的镜像时为存储错误
    /// （外键、CHECK 与部分唯一索引）。
    fn set_term_mirror(&mut self, id: TermId, mirror_of: Option<TermId>) -> StoreResult<()>;

    /// 分类为 unknown 的资源库词条，按 term_id 升序。
    fn unknown_terms(&mut self) -> StoreResult<Vec<TermRecord>>;
    /// 词条的 usage：当前基准中含有它的资源数（含回收站）；词条不存在时为 0。
    fn term_usage(&mut self, id: TermId) -> StoreResult<u64>;

    // ---------- 参考词库 ----------
    /// 全部参考词库，按 priority 升序。
    fn reference_vocabularies(&mut self) -> StoreResult<Vec<ReferenceVocabularyRecord>>;
    fn reference_vocabulary(
        &mut self,
        id: VocabularyId,
    ) -> StoreResult<Option<ReferenceVocabularyRecord>>;
    /// 名称已被占用（名称唯一）时为存储错误，调用方先检查。
    fn insert_reference_vocabulary(&mut self, v: &ReferenceVocabularyRecord) -> StoreResult<()>;
    /// 按 ID 更新全部可变字段（名称、启用、顺序、映射、标签表哈希、名单、备注、计数、更新时间）。
    fn update_reference_vocabulary(&mut self, v: &ReferenceVocabularyRecord) -> StoreResult<()>;
    /// 删除参考词库及其全部词条。引用这些词条的等价成员必须已由调用方移除（外键）。
    fn delete_reference_vocabulary(&mut self, id: VocabularyId) -> StoreResult<()>;
    /// 追加词条；(参考词库, 名称) 重复为存储错误。
    fn insert_reference_terms(
        &mut self,
        vocabulary: VocabularyId,
        terms: &[ReferenceTermInput],
    ) -> StoreResult<()>;
    /// 参考词库的全部词条，按 reference_term_id 升序。
    fn reference_terms_of(
        &mut self,
        vocabulary: VocabularyId,
    ) -> StoreResult<Vec<ReferenceTermRecord>>;
    fn reference_term(&mut self, id: ReferenceTermId) -> StoreResult<Option<ReferenceTermRecord>>;
    /// 修改来源分类与次数（名称与 ID 不变）。
    fn update_reference_term(
        &mut self,
        id: ReferenceTermId,
        source_category: &str,
        count: Option<u64>,
    ) -> StoreResult<()>;
    /// 删除词条。引用它们的等价成员必须已由调用方移除（外键）。
    fn delete_reference_terms(&mut self, ids: &[ReferenceTermId]) -> StoreResult<()>;
    /// `vocabularies` 中名称为 `name` 的参考词条（任意顺序）。
    fn reference_terms_named(
        &mut self,
        name: &str,
        vocabularies: &[VocabularyId],
    ) -> StoreResult<Vec<ReferenceTermRecord>>;
    /// 分类为 unknown 的资源库词条在 `vocabularies` 中的同名参考词条（unknown 的补全）。
    fn unknown_term_references(
        &mut self,
        vocabularies: &[VocabularyId],
    ) -> StoreResult<Vec<(TermId, ReferenceTermRecord)>>;

    // ---------- 等价 ----------
    /// 成员所在的等价组。
    fn equivalence_group_of(
        &mut self,
        member: MemberRef,
    ) -> StoreResult<Option<EquivalenceGroupId>>;
    /// 组的全部成员（资源库成员按 term_id、参考成员按 reference_term_id 升序）。
    fn equivalence_members(&mut self, group: EquivalenceGroupId) -> StoreResult<Vec<MemberRef>>;
    fn insert_equivalence_group(
        &mut self,
        group: EquivalenceGroupId,
        at: Timestamp,
    ) -> StoreResult<()>;
    /// 加入成员（参考成员的参考词库由存储层按词条取得）；词条已在某个组中、或组中已有同一参考词库的成员时
    /// 为存储错误。
    fn insert_equivalence_member(
        &mut self,
        group: EquivalenceGroupId,
        member: MemberRef,
    ) -> StoreResult<()>;
    /// 移除成员；不在任何组中时返回 false。
    fn delete_equivalence_member(&mut self, member: MemberRef) -> StoreResult<bool>;
    /// 删除组（成员必须已移除）。
    fn delete_equivalence_group(&mut self, group: EquivalenceGroupId) -> StoreResult<()>;
    /// 更新组的修改时间。
    fn touch_equivalence_group(
        &mut self,
        group: EquivalenceGroupId,
        at: Timestamp,
    ) -> StoreResult<()>;
    /// 与参考词条在同一等价组中的资源库词条，按名称升序。
    fn library_equivalents(&mut self, reference: ReferenceTermId) -> StoreResult<Vec<TermRecord>>;
    /// `vocabulary` 中有等价成员的参考词条（按 reference_term_id 升序）。
    fn equivalence_members_in(
        &mut self,
        vocabulary: VocabularyId,
    ) -> StoreResult<Vec<ReferenceTermId>>;

    // ---------- 实体 ----------
    fn entity(&mut self, id: EntityId) -> StoreResult<Option<EntityRecord>>;
    /// 同一 kind 中名称为 `name` 的实体。
    fn entity_named(&mut self, kind: EntityKind, name: &str) -> StoreResult<Option<EntityRecord>>;
    /// 同一 kind 中名称已存在时为存储错误（UNIQUE (kind, name)），调用方先检查。
    fn insert_entity(&mut self, entity: &EntityRecord) -> StoreResult<()>;
    /// 按 ID 更新名称、备注与修改时间（kind 不能修改）；名称冲突时为存储错误。
    fn update_entity(&mut self, entity: &EntityRecord) -> StoreResult<()>;
    /// 删除实体。仍有身份词条或固有属性引用它时为存储错误（外键），调用方先解除。
    fn delete_entity(&mut self, id: EntityId) -> StoreResult<()>;
    /// 实体的身份词条（`terms.entity_id` 为它的词条），按 term_id 升序。
    fn entity_terms(&mut self, id: EntityId) -> StoreResult<Vec<TermId>>;
    /// 设置或解除词条的实体关联；实体不存在时为存储错误（外键）。
    fn set_term_entity(&mut self, term: TermId, entity: Option<EntityId>) -> StoreResult<()>;
    /// 实体的固有属性，按 term_id 升序。
    fn entity_intrinsics(&mut self, id: EntityId) -> StoreResult<Vec<TermId>>;
    /// 整体替换固有属性；实体或词条不存在时为存储错误（外键）。
    fn set_entity_intrinsics(&mut self, id: EntityId, terms: &[TermId]) -> StoreResult<()>;

    // ---------- 问题（条件只由 `issues::sync` 与问题的用例维护） ----------
    fn issue(&mut self, id: IssueId) -> StoreResult<Option<Issue>>;
    /// 该类型该主题的 current 问题（open，或 dismissed 且条件仍成立）。
    fn current_issue(
        &mut self,
        kind: IssueKind,
        subject: &IssueSubject,
    ) -> StoreResult<Option<Issue>>;
    /// 违反 CHECK（`Issue::check`）或该主题已有 current 问题（部分唯一索引）时为存储错误。
    fn insert_issue(&mut self, issue: &Issue) -> StoreResult<()>;
    /// 按 ID 更新状态、current、resolved_by、修改与关闭时间；约束同 `insert_issue`。
    fn update_issue(&mut self, issue: &Issue) -> StoreResult<()>;
    /// `kinds` 中（为空时全部类型）状态为 `status` 的问题，按 created_at、issue_id 升序。
    fn issues_with_status(
        &mut self,
        kinds: &[IssueKind],
        status: IssueStatus,
    ) -> StoreResult<Vec<Issue>>;
    /// 删除该主题的全部问题（清除资源时），返回删除的数量。
    fn delete_issues_of(&mut self, kind: IssueKind, subject: &IssueSubject) -> StoreResult<u64>;

    // ---------- 抽检批次（计数由存储层维护，见 `BatchCounters`） ----------
    /// `ids` 中有基准行的资源的入批信息，保持给定顺序；不存在的跳过。
    fn entry_candidates(&mut self, ids: &[AssetId]) -> StoreResult<Vec<EntryCandidate>>;
    /// 插入批次（计数从 0 开始，忽略 `counts`）。
    fn insert_review_batch(&mut self, batch: &ReviewBatchRecord) -> StoreResult<()>;
    fn review_batch(&mut self, id: BatchId) -> StoreResult<Option<ReviewBatchRecord>>;
    /// 按 ID 更新状态、任务、决定与关闭时间（不写计数）。
    fn update_review_batch(&mut self, batch: &ReviewBatchRecord) -> StoreResult<()>;
    /// 加入成员（一次调用要么全部写入、要么不写）。资源没有基准行、已是另一个 open 批次的成员，或 (批次, 资源)、
    /// (批次, 名次) 重复、或成员是脱离的时为存储错误（同一资源同时至多在一个 open 批次中）。资源所在的 open 批次由
    /// 没有脱离的成员行与批次的状态得出：批次离开 open（决定、取消）时成员随之不再占用名额，不必逐个改写。
    fn insert_batch_members(&mut self, members: &[BatchMemberRecord]) -> StoreResult<()>;
    fn batch_member(
        &mut self,
        batch: BatchId,
        asset: &AssetId,
    ) -> StoreResult<Option<BatchMemberRecord>>;
    /// 按 (批次, 资源) 更新入批修订与哈希、结论、升级结果与缺陷（与 schema 的 CHECK 一致；不写 `detached`）。
    /// 脱离的成员只能把升级结果从无改为 skipped，其余修改为存储错误。
    fn update_batch_member(&mut self, member: &BatchMemberRecord) -> StoreResult<()>;
    /// 资源作为抽中、结论仍为 pending、没有脱离的成员所在的、还没有决定的批次（资源进出回收站时它们展示的
    /// excluded 随之变化；已决定的批次展示决定时的值）。
    fn pending_memberships(&mut self, asset: &AssetId) -> StoreResult<Vec<BatchId>>;
    /// 批次任务要处理的成员（按 asset_id 升序）及其标题（资源已清除时为空串）。
    fn batch_task_members(
        &mut self,
        batch: BatchId,
        set: MemberSet,
    ) -> StoreResult<Vec<(AssetId, String)>>;

    // ---------- 基准（只由 BaselineCommitter 写入） ----------
    /// 新资源的初始基准：revision 0、empty，`content_hash` 为空文档的哈希（blob 由调用方写入）。
    fn insert_baseline(&mut self, asset: &AssetId, content_hash: &str) -> StoreResult<()>;
    fn baseline(&mut self, asset: &AssetId) -> StoreResult<Option<BaselineRecord>>;
    /// 按哈希写入 blob；已存在时不做修改。
    fn insert_blob(&mut self, hash: &str, body: &str) -> StoreResult<()>;
    fn blob(&mut self, hash: &str) -> StoreResult<Option<String>>;
    /// 删除不再被任何基准、修订、快照条目、修补或修补过的产物引用的 blob，返回是否删除。
    fn delete_unreferenced_blob(&mut self, hash: &str) -> StoreResult<bool>;
    fn revision(&mut self, asset: &AssetId, revision: u64) -> StoreResult<Option<RevisionRecord>>;
    fn insert_revision(&mut self, revision: &RevisionRecord) -> StoreResult<()>;
    /// 更新基准行与投影（baseline_terms、baseline_items、item_terms），并维护词条的 usage。新状态不是 sampled
    /// 时清除 `review_batch_id`（是 sampled 时保持不变：统一词条记录改写 sampled 的基准）。
    fn write_baseline(&mut self, write: &BaselineWrite) -> StoreResult<()>;
    /// 只改基准行的修订、状态、protected、`review_batch_id` 与修改时间（内容与投影不变）。违反 schema 的 CHECK
    /// （protected 只在 draft、review_batch_id 只在 sampled 时）或批次不存在时为存储错误。
    fn set_baseline_state(&mut self, state: &BaselineState) -> StoreResult<()>;
    /// 资源当前基准中的词条，按 term_id 升序（没有基准时为空）。
    fn baseline_term_ids(&mut self, asset: &AssetId) -> StoreResult<Vec<TermId>>;
    /// 当前基准含有 `terms` 中任一词条的资源（含回收站中的），按 asset_id 升序，带标题（统一任务的任务项）。
    fn assets_with_terms(&mut self, terms: &[TermId]) -> StoreResult<Vec<(AssetId, String)>>;

    // ---------- 提议 ----------
    fn proposal(&mut self, id: ProposalId) -> StoreResult<Option<Proposal>>;
    /// 资源 status=pending 的提议，按创建时间升序。
    fn pending_proposals(&mut self, asset: &AssetId) -> StoreResult<Vec<Proposal>>;
    /// 资源 status=pending 的提议数。
    fn pending_proposal_count(&mut self, asset: &AssetId) -> StoreResult<u64>;
    /// 同一 (资源, 提供方, 类型) 最近的一条提议。
    fn latest_proposal(
        &mut self,
        asset: &AssetId,
        provider: &str,
        kind: ProposalKind,
    ) -> StoreResult<Option<Proposal>>;
    fn insert_proposal(&mut self, proposal: &Proposal) -> StoreResult<()>;
    /// 更新条目、状态与关闭时间。
    fn update_proposal(&mut self, proposal: &Proposal) -> StoreResult<()>;

    // ---------- 设置 ----------
    fn setting(&mut self, key: &str) -> StoreResult<Option<String>>;
    fn set_setting(&mut self, key: &str, value_json: &str) -> StoreResult<()>;

    // ---------- 远程提供方 ----------
    /// 全部 LLM 提供方，按名称升序。
    fn llm_providers(&mut self) -> StoreResult<Vec<crate::LlmProviderRecord>>;
    fn llm_provider(&mut self, name: &str) -> StoreResult<Option<crate::LlmProviderRecord>>;
    /// 新建或整体替换（按名称）。
    fn put_llm_provider(&mut self, provider: &crate::LlmProviderRecord) -> StoreResult<()>;
    /// 不存在时返回 false。
    fn delete_llm_provider(&mut self, name: &str) -> StoreResult<bool>;
    /// 全部区域提供方，按名称升序。
    fn region_providers(&mut self) -> StoreResult<Vec<crate::RegionProviderRecord>>;
    fn region_provider(&mut self, name: &str) -> StoreResult<Option<crate::RegionProviderRecord>>;
    fn put_region_provider(&mut self, provider: &crate::RegionProviderRecord) -> StoreResult<()>;
    fn delete_region_provider(&mut self, name: &str) -> StoreResult<bool>;

    // ---------- 提示词预设（只有用户预设；内置预设来自程序） ----------
    /// 一种用途的用户预设（None 为全部），按用途、名称升序。
    fn prompt_presets(
        &mut self,
        purpose: Option<descrit_domain::prompt::PromptPurpose>,
    ) -> StoreResult<Vec<descrit_domain::prompt::PromptPreset>>;
    fn prompt_preset(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptPreset>>;
    /// 新建或更新（名称与 updated_at）。名称的唯一性由调用方先检查。
    fn put_prompt_preset(
        &mut self,
        preset: &descrit_domain::prompt::PromptPreset,
    ) -> StoreResult<()>;
    /// 连同全部版本删除；不存在时返回 false。
    fn delete_prompt_preset(&mut self, id: descrit_domain::UserPresetId) -> StoreResult<bool>;
    /// 全部版本，按版本号降序。
    fn prompt_versions(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Vec<descrit_domain::prompt::PromptVersion>>;
    /// 最新版本（预设不存在时为 None）。
    fn latest_prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptVersion>>;
    fn prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
        version: u32,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptVersion>>;
    /// 追加一个版本（`created_at` 必须有值）。
    fn insert_prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
        version: &descrit_domain::prompt::PromptVersion,
    ) -> StoreResult<()>;

    // ---------- 调用记录 ----------
    /// 写入资源一步的调用记录，整条替换这一步之前的记录（每个资源每步只保留最近一次）。替换别的任务项的记录时，
    /// 记下被替换的（任务、任务项、步骤）与替换它的任务，之前指向被替换的记录所属任务的条目改为指向这个任务。
    /// 资源已被清除（资源行不存在）时什么都不写。
    fn put_annotation_call(&mut self, call: &EncodedCall) -> StoreResult<()>;
    fn annotation_call(
        &mut self,
        id: descrit_domain::CallId,
    ) -> StoreResult<Option<descrit_domain::CallRecord>>;
}

/// 任务项的状态（`Tx::item_states`）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemState {
    pub key: String,
    pub status: ItemStatus,
    pub error: Option<ErrorCode>,
}

/// 写入 CAS 前的临时文件。
#[derive(Debug)]
pub struct StagedBlob {
    pub asset_id: AssetId,
    pub byte_size: u64,
    pub temp_path: PathBuf,
}

/// 内容寻址存储：原始字节，只读。
pub trait Cas: Send + Sync {
    /// 边复制边计算 SHA-256，写入临时文件。
    fn stage(&self, reader: &mut dyn Read) -> io::Result<StagedBlob>;
    /// 原子重命名进 CAS；内容已存在时丢弃临时文件。
    fn commit(&self, staged: StagedBlob) -> io::Result<()>;
    fn discard(&self, staged: StagedBlob);
    fn path(&self, id: &AssetId) -> PathBuf;
    /// 打开原始字节，返回读取端与字节数（导出时原样复制）；不存在时为 `NotFound`。
    fn open(&self, id: &AssetId) -> io::Result<(Box<dyn Read + Send>, u64)>;
    /// 删除文件；不存在时视为成功。
    fn remove(&self, id: &AssetId) -> io::Result<()>;
}

/// 读取或解码图片失败。
#[derive(Debug, Clone, thiserror::Error)]
#[error("{message}")]
pub struct MediaError {
    pub kind: MediaErrorKind,
    pub message: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaErrorKind {
    /// 无法读取或解码
    Unreadable,
    /// 像素数或解码所需内存超过上限（契约 `media_too_large`）
    TooLarge,
}

impl MediaError {
    pub fn unreadable(message: impl Into<String>) -> Self {
        Self {
            kind: MediaErrorKind::Unreadable,
            message: message.into(),
        }
    }

    pub fn too_large(message: impl Into<String>) -> Self {
        Self {
            kind: MediaErrorKind::TooLarge,
            message: message.into(),
        }
    }
}

/// EXIF 方向校正后的宽高。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageInfo {
    pub width: u32,
    pub height: u32,
}

pub trait Thumbnailer: Send + Sync {
    fn probe(&self, src: &Path, media: MediaType) -> Result<ImageInfo, MediaError>;
    /// 返回缩略图路径；不存在时从 `src` 生成。
    fn ensure(&self, id: &AssetId, src: &Path, size: u32) -> Result<PathBuf, MediaError>;
    /// 删除该资源的全部缩略图。
    fn remove_all(&self, id: &AssetId) -> io::Result<()>;
}

/// 打开的本地文件。
pub struct OpenedFile {
    pub reader: Box<dyn Read + Send>,
    /// 解析符号链接后的真实路径，并已确认它指向的正是打开的那个文件
    pub real_path: PathBuf,
}

/// 服务器本地文件（路径导入）。
pub trait LocalFiles: Send + Sync {
    /// `path` 在这个文件系统上是否为绝对路径。
    /// 由端口判断而不是直接用 `Path::is_absolute`：宿主系统的规则（例如 Windows 需要盘符）
    /// 只适用于真实文件系统，测试用的内存实现有自己的路径形式。
    fn is_absolute(&self, path: &Path) -> bool;
    /// 解析符号链接后的绝对路径。
    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf>;
    /// `path` 为文件时返回它自己；为目录时列出其中的文件（跳过隐藏项与符号链接），按路径排序。
    fn list_files(&self, path: &Path, recursive: bool) -> io::Result<Vec<PathBuf>>;
    /// 打开文件。实现必须保证 `real_path` 与打开的文件是同一个（检查与打开之间文件可能被替换），
    /// 调用方据此判断文件是否仍在导入根目录内。
    fn open(&self, path: &Path) -> io::Result<OpenedFile>;
}

/// 上传文件的暂存区。
pub trait UploadStaging: Send + Sync {
    fn write(&self, session: UploadSessionId, key: &str, reader: &mut dyn Read) -> io::Result<u64>;
    fn open(&self, session: UploadSessionId, key: &str) -> io::Result<Box<dyn Read + Send>>;
    fn remove(&self, session: UploadSessionId, key: &str) -> io::Result<()>;
    fn remove_session(&self, session: UploadSessionId) -> io::Result<()>;
    /// 暂存区中存在的会话。
    fn sessions(&self) -> io::Result<Vec<UploadSessionId>>;
    /// 会话中暂存的文件 key；会话目录不存在时为空。
    fn keys(&self, session: UploadSessionId) -> io::Result<Vec<String>>;
}

pub trait Clock: Send + Sync {
    fn now(&self) -> Timestamp;
}

pub trait IdGen: Send + Sync {
    fn ulid(&self) -> ulid::Ulid;
}

/// 推送给前端的事件。
pub trait EventSink: Send + Sync {
    fn publish(&self, event: Event);
}

/// 通知调度器有新的可执行任务。
pub trait JobWaker: Send + Sync {
    fn wake(&self);
}
