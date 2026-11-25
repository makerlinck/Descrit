//! Descrit 应用层：用例与端口。所有写操作都经过这里。

mod annotate;
mod assets;
mod baseline;
mod collections;
mod imports;
mod jobs;
#[cfg(test)]
mod m2a_tests;
mod media;
pub mod ml;
mod models;
mod nl;
pub mod ports;
mod proposals;
mod seed;
mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod vocabulary;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use descrit_domain::{
    AssetId, DomainError, ErrorCode, JobId, MAX_EVENT_ASSET_IDS, ModelProblem, TermId,
};

pub use annotate::{AnnotateRequest, RunRequest};
pub use baseline::{
    BaselineCommitRequest, CommitResult, ProposalRejection, canonical_json, empty_document_json,
    sha256_hex,
};
pub use collections::CollectionChange;
pub use imports::{StagedUpload, UploadBatch};
pub use jobs::{Step, StepReport};
pub use media::THUMB_SIZES;
pub use ml::*;
pub use models::{Annotator, ModelTest, ModelTestTag};
pub use nl::nl_language;
pub use ports::*;
pub use settings::{AUTOFILL_KEY, AutofillPatch, read_autofill};
pub use vocabulary::{TermCreate, TermPatch};

/// 推送给前端的事件（契约 `Event` 的内部形式；任务事件只带 ID，由传输层补全）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Event {
    JobUpdated(JobId),
    /// 空数组表示数量过多，客户端应整体刷新
    AssetsChanged(Vec<AssetId>),
    CollectionsChanged,
    LibraryChanged,
    /// 基准产生了新修订：(资源, 新的当前修订)；空数组表示数量过多
    BaselineChanged(Vec<(AssetId, u64)>),
    /// 这些资源的提议发生了变化；空数组表示数量过多
    ProposalsChanged(Vec<AssetId>),
    TermsChanged,
    SettingsChanged,
}

impl Event {
    /// 资源变更事件；超过上限时发送空数组。
    pub fn assets_changed(mut ids: Vec<AssetId>) -> Self {
        if ids.len() > MAX_EVENT_ASSET_IDS {
            ids.clear();
        }
        Event::AssetsChanged(ids)
    }

    pub fn baseline_changed(mut items: Vec<(AssetId, u64)>) -> Self {
        if items.len() > MAX_EVENT_ASSET_IDS {
            items.clear();
        }
        Event::BaselineChanged(items)
    }

    pub fn proposals_changed(mut ids: Vec<AssetId>) -> Self {
        if ids.len() > MAX_EVENT_ASSET_IDS {
            ids.clear();
        }
        Event::ProposalsChanged(ids)
    }
}

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("not found: {0}")]
    NotFound(String),
    #[error("invalid request: {0}")]
    Invalid(String),
    /// 请求中某个字段不合法（`details.path`）
    #[error("invalid request: {path}: {message}")]
    InvalidAt { path: String, message: String },
    #[error("conflict: {0}")]
    Conflict(String),
    /// 基准提交的 expected_revision 不是当前修订（`details.current_revision`）
    #[error("revision conflict: current revision is {current}")]
    RevisionConflict { current: u64 },
    /// 词条名或别名已存在（`details.term_id`）
    #[error("term exists: {name}")]
    TermExists { name: String, term_id: TermId },
    /// 与已有词条只差大小写或空格/下划线（`details.term_ids`）
    #[error("near duplicate of existing terms: {name}")]
    NearDuplicate { name: String, term_ids: Vec<TermId> },
    /// 模型文件或推理运行库不可用（`details.problem`）
    #[error("model unavailable ({}): {message}", problem.as_str())]
    ModelUnavailable {
        problem: ModelProblem,
        message: String,
    },
    #[error("path not allowed: {0}")]
    PathNotAllowed(String),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),
    #[error("internal error: {0}")]
    Internal(String),
}

impl AppError {
    pub fn code(&self) -> ErrorCode {
        match self {
            Self::NotFound(_) => ErrorCode::NotFound,
            Self::Invalid(_) | Self::InvalidAt { .. } => ErrorCode::InvalidRequest,
            Self::Conflict(_) => ErrorCode::Conflict,
            Self::RevisionConflict { .. } => ErrorCode::RevisionConflict,
            Self::TermExists { .. } => ErrorCode::TermExists,
            Self::NearDuplicate { .. } => ErrorCode::NearDuplicate,
            Self::ModelUnavailable { .. } => ErrorCode::ModelUnavailable,
            Self::PathNotAllowed(_) => ErrorCode::PathNotAllowed,
            Self::Store(_) | Self::Io(_) | Self::Internal(_) => ErrorCode::Internal,
        }
    }
}

impl From<DomainError> for AppError {
    fn from(e: DomainError) -> Self {
        match e {
            DomainError::Invalid(m) => Self::Invalid(m),
            DomainError::Conflict(m) => Self::Conflict(m),
            DomainError::InvalidAt { path, message } => Self::InvalidAt { path, message },
        }
    }
}

impl From<ModelError> for AppError {
    fn from(e: ModelError) -> Self {
        match e {
            ModelError::NotFound(id) => Self::NotFound(format!("model {id}")),
            ModelError::Unavailable { problem, message } => {
                Self::ModelUnavailable { problem, message }
            }
            ModelError::Inference(m) => Self::Internal(format!("inference failed: {m}")),
        }
    }
}

pub type AppResult<T> = Result<T, AppError>;

/// 服务器形态下允许路径导入的根目录。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImportRoot {
    /// 解析符号链接后的绝对路径
    pub path: PathBuf,
    pub label: String,
}

/// 用例需要的全部端口。
#[derive(Clone)]
pub struct Ports {
    pub store: Arc<dyn Store>,
    pub cas: Arc<dyn Cas>,
    pub thumbs: Arc<dyn Thumbnailer>,
    pub decoder: Arc<dyn ImageDecoder>,
    pub models: Arc<dyn Models>,
    pub files: Arc<dyn LocalFiles>,
    pub staging: Arc<dyn UploadStaging>,
    pub clock: Arc<dyn Clock>,
    pub ids: Arc<dyn IdGen>,
    pub events: Arc<dyn EventSink>,
    pub waker: Arc<dyn JobWaker>,
}

/// 用例集合。方法是同步的（内部有 SQLite 与文件 IO），异步调用方应放到阻塞线程中执行。
pub struct App {
    ports: Ports,
    import_roots: Vec<ImportRoot>,
    /// 标注任务的流水线：推理当前项时解码与预处理下一项
    prefetch: Mutex<Option<annotate::Prefetch>>,
}

impl App {
    pub fn new(ports: Ports, import_roots: Vec<ImportRoot>) -> Self {
        Self {
            ports,
            import_roots,
            prefetch: Mutex::new(None),
        }
    }

    pub fn import_roots(&self) -> &[ImportRoot] {
        &self.import_roots
    }

    fn publish(&self, event: Event) {
        self.ports.events.publish(event);
    }
}
