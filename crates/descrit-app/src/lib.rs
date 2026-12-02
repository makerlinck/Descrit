//! Descrit 应用层：用例与端口。所有写操作都经过这里。

mod acquire;
mod annotate;
mod annotate_remote;
mod assets;
mod baseline;
mod batches;
mod calls;
mod collections;
mod compile;
mod dataset_ports;
mod datasets;
mod entities;
mod equivalence;
mod exports;
mod fetch;
#[cfg(test)]
mod fetch_tests;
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
#[cfg(test)]
mod m3_tests;
#[cfg(test)]
mod m4_tests;
#[cfg(test)]
mod m4b_tests;
mod media;
pub mod ml;
mod models;
mod nl;
mod patches;
pub mod ports;
mod profiles;
mod prompts;
mod proposals;
mod providers;
#[cfg(test)]
mod providers_tests;
mod references;
pub mod remote;
mod seed;
mod seed_datasets;
mod seed_review;
mod settings;
#[cfg(any(test, feature = "testing"))]
pub mod testing;
#[cfg(any(test, feature = "testing"))]
pub mod testing_datasets;
#[cfg(any(test, feature = "testing"))]
pub mod testing_remote;
mod unify;
mod vocabulary;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};

use descrit_domain::compile::{ConfigError, TargetProblem};
use descrit_domain::{
    AssetId, BatchId, BuildId, DatasetId, DomainError, EntityId, ErrorCode, JobId,
    MAX_EVENT_ASSET_IDS, ModelProblem, ProfileId, RunId, TargetId, TermId, VocabularyId,
};

pub use annotate::{
    AnnotateRequest, AnnotatorRun, DescriptionRunRequest, PromptRefRequest, RegionRunRequest,
    RunRequest,
};
pub use baseline::{
    BaselineCommitRequest, CommitResult, ProposalAcceptance, ProposalRejection, canonical_json,
    empty_document_json, sha256_hex,
};
pub use batches::{BatchCreate, STEP_MEMBERS};
pub use calls::RegeneratedImage;
pub use collections::CollectionChange;
pub use compile::{
    Preview, PreviewRequest, PreviewSample, PreviewSource, STEP_ENTRIES as COMPILE_STEP_ENTRIES,
};
pub use dataset_ports::*;
pub use datasets::{BuildCreate, DatasetPatch, TargetCreate, TargetPatch};
pub use entities::{EntityCreate, EntityPatch};
pub use exports::{ZipParams, ZipPlan};
pub use fetch::{CatalogItem, catalog_items};
pub use imports::{StagedUpload, UploadBatch};
pub use issues::IssueSelection;
pub use issues::PatchStaleSnapshot;
pub use jobs::{Step, StepReport};
pub use media::THUMB_SIZES;
pub use ml::*;
pub use models::{Annotator, ModelTest, ModelTestTag};
pub use nl::nl_language;
pub use ports::*;
pub use prompts::{PromptPresetSummary, PromptPresetView};
pub use providers::*;
pub use references::{CsvOptions, ReferenceImport, ReferencePatch};
pub use remote::*;
pub use seed_datasets::DatasetSeedReport;
pub use seed_review::{ReviewPlan, ReviewSeedReport};
pub use settings::{
    AUTOFILL_KEY, AppSettings, AutofillPatch, NL_GATE_KEY, NlGatePatch, SettingsPatch,
    read_autofill, read_nl_gate,
};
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
    /// 这些数据集本身、成员（含成员进出回收站与被清除）、目标、构建、修补或导出记录变化（至多 100 个；空数组
    /// 表示数量过多，客户端整体刷新）
    DatasetsChanged(Vec<DatasetId>),
    /// 一个数据集中这些构建的运行状态与统计、产物或修补变化（至多 100 个）
    BuildsChanged(DatasetId, Vec<BuildId>),
    /// 这些 profile 新建、改名、保存了新版本或被删除（至多 100 个）
    ProfilesChanged(Vec<ProfileId>),
    /// LLM 提供方新建、修改、删除，或它们的状态（problem、used_by）变化
    LlmProvidersChanged,
    /// 区域提供方新建、修改、删除，或它们的状态变化
    RegionProvidersChanged,
    /// 提示词预设新建、改名、删除或保存了新版本
    PromptsChanged,
    /// 凭据新建、替换、删除，或引用它们的提供方变化
    CredentialsChanged,
}

/// 带 ID 列表的事件每条至多 100 个（契约 `DatasetsChangedEvent` 等的 `maxItems`）。
pub const MAX_EVENT_IDS: usize = 100;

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

    /// 数据集变化的事件（去重；没有时不推送；超过 100 个时为空数组，表示整体刷新）。
    pub fn datasets_changed(ids: impl IntoIterator<Item = DatasetId>) -> Vec<Self> {
        let ids: std::collections::BTreeSet<DatasetId> = ids.into_iter().collect();
        if ids.is_empty() {
            return Vec::new();
        }
        if ids.len() > MAX_EVENT_IDS {
            return vec![Event::DatasetsChanged(Vec::new())];
        }
        vec![Event::DatasetsChanged(ids.into_iter().collect())]
    }

    /// 构建变化的事件（同一数据集，去重，每条至多 100 个）。
    pub fn builds_changed(dataset: DatasetId, ids: impl IntoIterator<Item = BuildId>) -> Vec<Self> {
        let ids: std::collections::BTreeSet<BuildId> = ids.into_iter().collect();
        let ids: Vec<BuildId> = ids.into_iter().collect();
        ids.chunks(MAX_EVENT_IDS)
            .map(|c| Event::BuildsChanged(dataset, c.to_vec()))
            .collect()
    }

    pub fn profiles_changed(ids: impl IntoIterator<Item = ProfileId>) -> Vec<Self> {
        let ids: std::collections::BTreeSet<ProfileId> = ids.into_iter().collect();
        let ids: Vec<ProfileId> = ids.into_iter().collect();
        ids.chunks(MAX_EVENT_IDS)
            .map(|c| Event::ProfilesChanged(c.to_vec()))
            .collect()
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
    /// 提交标注时远程提供方（或 LLM 提供方下的模型）不存在，或它引用的凭据不存在：错误码为
    /// `llm_unavailable` 或 `region_unavailable`（`details.provider`、`details.problem`）
    #[error("{message}")]
    RemoteUnavailable {
        code: ErrorCode,
        provider: String,
        problem: RemoteRunProblem,
        message: String,
    },
    #[error("path not allowed: {0}")]
    PathNotAllowed(String),
    /// 编译配置或绑定不合法（`details.pointer`）
    #[error("invalid request: {0}")]
    InvalidConfig(ConfigError),
    /// 冲突，带供界面使用的 details（契约 `ErrorCode` 的 M3 用法）
    #[error("conflict: {message}")]
    ConflictWith {
        message: String,
        details: ConflictDetails,
    },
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
            Self::Conflict(_)
            | Self::VocabularyConflict { .. }
            | Self::EntityConflict { .. }
            | Self::ConflictWith { .. } => ErrorCode::Conflict,
            Self::InvalidConfig(_) => ErrorCode::InvalidRequest,
            Self::RevisionConflict { .. } => ErrorCode::RevisionConflict,
            Self::TermExists { .. } => ErrorCode::TermExists,
            Self::NearDuplicate { .. } => ErrorCode::NearDuplicate,
            Self::ModelUnavailable { .. } => ErrorCode::ModelUnavailable,
            Self::RemoteUnavailable { code, .. } => *code,
            Self::PathNotAllowed(_) => ErrorCode::PathNotAllowed,
            Self::Store(_) | Self::Io(_) | Self::Internal(_) => ErrorCode::Internal,
        }
    }
}

/// 提交标注时远程提供方不可用的原因（`details.problem`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteRunProblem {
    /// 提供方或 LLM 提供方下的模型不存在
    NotFound,
    /// 引用的凭据不存在
    CredentialMissing,
}

impl RemoteRunProblem {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotFound => "not_found",
            Self::CredentialMissing => "credential_missing",
        }
    }
}

/// 409 `conflict` 的 details（契约 `ErrorCode`）：删除被引用的 profile 时为 target_id 或 run_id；预览、构建与补编译
/// 因目标的问题被拒绝时为 problems（构建时另带 target_id）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ConflictDetails {
    Target(TargetId),
    Run(RunId),
    /// 与之冲突的、进行中的导出（同一目录或互为上下级）
    Export(descrit_domain::ExportId),
    Problems {
        target: Option<TargetId>,
        problems: Vec<TargetProblem>,
    },
    /// 清单项的当前状态（installed / present 时不能获取）
    CatalogState(CatalogState),
    /// 进行中的任务（同一清单项已有排队中或进行中的获取任务）
    Job(JobId),
    /// 以它为自动填充主来源的类型（删除提供方或移除模型时）
    UsedByKinds(Vec<descrit_domain::ProposalKind>),
    /// 引用它的提供方（删除凭据时），按 type、name 排序
    UsedByProviders(Vec<descrit_domain::ProviderRef>),
}

impl From<ConfigError> for AppError {
    fn from(e: ConfigError) -> Self {
        Self::InvalidConfig(e)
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

/// 服务器上允许导出的根目录（`<data>/exports` 与配置的 `export_roots`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportRoot {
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
    /// 导出的写入端（服务器目录与 zip 流）
    pub exports: Arc<dyn ExportSinks>,
    /// 远程 LLM（对话与列出模型）
    pub llm: Arc<dyn LlmClient>,
    /// 区域提供方（`/info` 与 `locate`）
    pub region: Arc<dyn RegionClient>,
    /// 凭据的存储
    pub secrets: Arc<dyn Secrets>,
    /// 提供方 base_url 的校验与规范化
    pub endpoints: Arc<dyn EndpointPolicy>,
}

/// 用例集合。方法是同步的（内部有 SQLite 与文件 IO），异步调用方应放到阻塞线程中执行。
pub struct App {
    ports: Ports,
    import_roots: Vec<ImportRoot>,
    export_roots: Vec<ExportRoot>,
    /// 编译任务本次执行用的运行上下文（词条事实等）：任务每次开始执行（首次与续跑）时读取一次
    compile_runs: Mutex<std::collections::HashMap<JobId, Arc<compile::RunState>>>,
    /// 标注任务的流水线：推理当前项时解码与预处理下一项
    prefetch: Mutex<Option<annotate::Prefetch>>,
    /// 含远程 run 的标注任务本次执行的快照（提供方的配置、凭据与 `/info`，熔断的计数）：任务每次开始执行时读取一次
    remote_sessions: Mutex<std::collections::HashMap<JobId, Arc<annotate_remote::RemoteSession>>>,
    /// 正在执行的一步的取消标记（获取任务的下载、标注任务的远程请求）：取消任务或关闭服务时设置
    job_cancels: Mutex<std::collections::HashMap<JobId, Arc<AtomicBool>>>,
    /// 服务正在关闭：之后开始的下载立即中止
    stopping: AtomicBool,
    /// 获取任务在下载过程中推送进度的最小间隔（毫秒）
    progress_interval_ms: AtomicU64,
    /// 凭据与远程提供方的写入互斥（保存提供方时检查凭据存在、删除凭据时检查没有引用）
    remote_writes: Mutex<()>,
}

impl App {
    pub fn new(ports: Ports, import_roots: Vec<ImportRoot>, export_roots: Vec<ExportRoot>) -> Self {
        Self {
            ports,
            import_roots,
            export_roots,
            compile_runs: Mutex::new(std::collections::HashMap::new()),
            prefetch: Mutex::new(None),
            remote_sessions: Mutex::new(std::collections::HashMap::new()),
            job_cancels: Mutex::new(std::collections::HashMap::new()),
            stopping: AtomicBool::new(false),
            progress_interval_ms: AtomicU64::new(250),
            remote_writes: Mutex::new(()),
        }
    }

    pub fn import_roots(&self) -> &[ImportRoot] {
        &self.import_roots
    }

    pub fn export_roots(&self) -> &[ExportRoot] {
        &self.export_roots
    }

    fn publish(&self, event: Event) {
        self.ports.events.publish(event);
    }
}
