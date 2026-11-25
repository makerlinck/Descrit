//! 端口：应用层需要的外部能力，由适配器实现。

use std::collections::HashMap;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use descrit_domain::{
    Asset, AssetId, AssetStatus, Collection, CollectionId, ErrorCode, ItemResult, ItemStatus, Job,
    JobId, JobItem, JobStatus, MediaType, ResourceClass, Source, Timestamp, UploadSession,
    UploadSessionId,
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

/// 事务句柄，包含 M1 用到的全部仓储操作。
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
    /// 删除资源行、来源记录与集合成员关系。
    fn delete_asset(&mut self, id: &AssetId) -> StoreResult<()>;

    // ---------- 集合 ----------
    fn collection(&mut self, id: CollectionId) -> StoreResult<Option<Collection>>;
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
    /// 最早创建的、可以执行的 queued 任务（held 的除外）。
    fn next_runnable_job(&mut self, classes: &[ResourceClass]) -> StoreResult<Option<Job>>;
    /// 删除任务记录及其任务项、上传会话。
    fn delete_job(&mut self, id: JobId) -> StoreResult<()>;
    /// 追加任务项（key 重复的忽略），返回实际插入的数量。
    fn insert_items(&mut self, job: JobId, items: &[JobItem]) -> StoreResult<u64>;
    /// 按插入顺序的第一个 pending 项。
    fn next_pending_item(&mut self, job: JobId) -> StoreResult<Option<JobItem>>;
    fn set_item_result(&mut self, job: JobId, key: &str, result: &ItemResult) -> StoreResult<()>;
    /// 可重试的失败项改回 pending，返回数量；只取决于内容的失败（`ErrorCode::is_content_error`）保持 failed。
    fn reset_failed_items(&mut self, job: JobId) -> StoreResult<u64>;
    /// 全部任务项的 key、状态与错误码。
    fn item_states(&mut self, job: JobId) -> StoreResult<Vec<ItemState>>;
    /// pending 项改为 skipped，返回数量。
    fn skip_pending_items(&mut self, job: JobId) -> StoreResult<u64>;
    fn item_count(&mut self, job: JobId) -> StoreResult<u64>;

    // ---------- 上传会话 ----------
    fn insert_upload(&mut self, session: &UploadSession) -> StoreResult<()>;
    fn upload(&mut self, id: UploadSessionId) -> StoreResult<Option<UploadSession>>;
    fn update_upload(&mut self, session: &UploadSession) -> StoreResult<()>;
    fn open_uploads(&mut self) -> StoreResult<Vec<UploadSession>>;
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
