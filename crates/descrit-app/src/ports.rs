//! 端口：应用层需要的外部能力，由适配器实现。

use std::collections::{HashMap, HashSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use descrit_domain::{
    Asset, AssetId, AssetStatus, BaselineContent, Collection, CollectionId, ErrorCode, ItemResult,
    ItemStatus, Job, JobId, JobItem, JobStatus, MediaType, Proposal, ProposalId, ProposalKind,
    Rating, ReferenceSize, ReviewState, RevisionAction, Source, TermCategory, TermId, TermTrait,
    Timestamp, UploadSession, UploadSessionId,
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
}

/// 词条（存储行）。
#[derive(Clone, Debug, PartialEq)]
pub struct TermRecord {
    pub id: TermId,
    pub name: String,
    pub category: TermCategory,
    pub traits: Vec<TermTrait>,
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

/// 事务句柄，包含全部仓储操作。按「资源」「集合」「任务」「上传」「词表」「基准」「提议」「设置」分段。
pub trait Tx {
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
    /// 清除资源：删除资源行、来源记录、集合成员关系、基准与投影、修订、提议，减少相关词条的 usage，
    /// 最后删除不再被任何基准或修订引用的 blob。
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
    fn insert_term(
        &mut self,
        name: &str,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<TermId>;
    fn update_term(
        &mut self,
        id: TermId,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<()>;
    /// 词条的别名，按名称升序。
    fn term_aliases(&mut self, id: TermId) -> StoreResult<Vec<String>>;
    fn insert_alias(&mut self, alias: &str, term: TermId) -> StoreResult<()>;
    /// 删除 `term` 的别名 `alias`；不存在时返回 false。
    fn delete_alias(&mut self, alias: &str, term: TermId) -> StoreResult<bool>;
    /// 整体替换直接蕴含关系。
    fn set_implications(&mut self, term: TermId, implied: &[TermId]) -> StoreResult<()>;
    /// 从 `starts` 出发沿蕴含关系（term → implied）直接或间接可达的词条（含 `starts` 本身）。
    fn implied_closure(&mut self, starts: &[TermId]) -> StoreResult<HashSet<TermId>>;
    /// 这份标签表（按文件的 sha256）是否已导入词表。
    fn vocabulary_imported(&mut self, tags_sha256: &str) -> StoreResult<bool>;
    fn record_vocabulary_import(
        &mut self,
        tags_sha256: &str,
        model_id: &str,
        at: Timestamp,
    ) -> StoreResult<()>;

    // ---------- 基准（只由 BaselineCommitter 写入） ----------
    /// 新资源的初始基准：revision 0、empty，`content_hash` 为空文档的哈希（blob 由调用方写入）。
    fn insert_baseline(&mut self, asset: &AssetId, content_hash: &str) -> StoreResult<()>;
    fn baseline(&mut self, asset: &AssetId) -> StoreResult<Option<BaselineRecord>>;
    /// 按哈希写入 blob；已存在时不做修改。
    fn insert_blob(&mut self, hash: &str, body: &str) -> StoreResult<()>;
    fn blob(&mut self, hash: &str) -> StoreResult<Option<String>>;
    /// 删除不再被任何基准或修订引用的 blob，返回是否删除。
    fn delete_unreferenced_blob(&mut self, hash: &str) -> StoreResult<bool>;
    fn revision(&mut self, asset: &AssetId, revision: u64) -> StoreResult<Option<RevisionRecord>>;
    fn insert_revision(&mut self, revision: &RevisionRecord) -> StoreResult<()>;
    /// 更新基准行与投影（baseline_terms、baseline_items、item_terms），并维护词条的 usage。
    fn write_baseline(&mut self, write: &BaselineWrite) -> StoreResult<()>;

    // ---------- 提议 ----------
    fn proposal(&mut self, id: ProposalId) -> StoreResult<Option<Proposal>>;
    /// 资源 status=pending 的提议，按创建时间升序。
    fn pending_proposals(&mut self, asset: &AssetId) -> StoreResult<Vec<Proposal>>;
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
