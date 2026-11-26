//! Descrit 应用层：用例与端口。所有写操作都经过这里。

mod annotate;
mod assets;
mod baseline;
mod batches;
mod collections;
mod entities;
mod equivalence;
mod imports;
mod issues;
mod jobs;
#[cfg(test)]
mod m2a_tests;
#[cfg(test)]
mod m2b_batch_tests;
#[cfg(test)]
mod m2b_issue_tests;
#[cfg(test)]
mod m2b_terms_tests;
#[cfg(test)]
mod m2b_tests;
#[cfg(test)]
mod m2b_unify_tests;
mod media;
pub mod ml;
mod models;
mod nl;
pub mod ports;
mod proposals;
mod references;
mod seed;
mod seed_review;
mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
mod unify;
mod vocabulary;

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use descrit_domain::{
    AssetId, BatchId, DomainError, EntityId, ErrorCode, JobId, MAX_EVENT_ASSET_IDS, ModelProblem,
    TermId, VocabularyId,
};

pub use annotate::{AnnotateRequest, RunRequest};
pub use baseline::{
    BaselineCommitRequest, CommitResult, ProposalRejection, canonical_json, empty_document_json,
    sha256_hex,
};
pub use batches::{BatchCreate, STEP_MEMBERS};
pub use collections::CollectionChange;
pub use entities::{EntityCreate, EntityPatch};
pub use imports::{StagedUpload, UploadBatch};
pub use issues::IssueSelection;
pub use jobs::{Step, StepReport};
pub use media::THUMB_SIZES;
pub use ml::*;
pub use models::{Annotator, ModelTest, ModelTestTag};
pub use nl::nl_language;
pub use ports::*;
pub use references::{CsvOptions, ReferenceImport, ReferencePatch};
pub use seed_review::{ReviewPlan, ReviewSeedReport};
pub use settings::{AUTOFILL_KEY, AutofillPatch, read_autofill};
pub use unify::STEP_ASSETS as UNIFY_STEP_ASSETS;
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
    /// 参考词库被导入、修改、删除、排序，或模型标签表被登记 / 更新
    ReferenceVocabulariesChanged,
    /// 问题被打开、解决、忽略、重新打开（或随资源一起删除）
    IssuesChanged,
    /// 实体被新建、修改或删除
    EntitiesChanged,
    /// 这些抽检批次的状态或计数变化（至多 100 个；更多时分成几条）
    ReviewBatchesChanged(Vec<BatchId>),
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

    /// 抽检批次变化的事件，每条至多 100 个批次（契约 `ReviewBatchesChangedEvent.batch_ids` 的 `maxItems`）。
    pub fn review_batches_changed(ids: impl IntoIterator<Item = BatchId>) -> Vec<Self> {
        batches::batches_changed(&ids.into_iter().collect())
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
    /// 上传的文件无法解析（`details.line`，从 1 开始）
    #[error("invalid request: line {line}: {message}")]
    InvalidLine { line: u64, message: String },
    /// 请求体或文件超过上限
    #[error("payload too large: {0}")]
    TooLarge(String),
    #[error("conflict: {0}")]
    Conflict(String),
    /// 等价组中同一参考词库的成员不能超过一个（`details.reference_vocabulary_id`）
    #[error("conflict: {message}")]
    VocabularyConflict {
        message: String,
        vocabulary: VocabularyId,
    },
    /// 基准提交的 expected_revision 不是当前修订（`details.current_revision`）
    #[error("revision conflict: current revision is {current}")]
    RevisionConflict { current: u64 },
    /// 词条已是别的实体的身份词条（`details.entity_id`）
    #[error("conflict: {message}")]
    EntityConflict { message: String, entity: EntityId },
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
            Self::Invalid(_) | Self::InvalidAt { .. } | Self::InvalidLine { .. } => {
                ErrorCode::InvalidRequest
            }
            Self::TooLarge(_) => ErrorCode::PayloadTooLarge,
            Self::Conflict(_) | Self::VocabularyConflict { .. } | Self::EntityConflict { .. } => {
                ErrorCode::Conflict
            }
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
