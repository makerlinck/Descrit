//! 持久任务：状态机、逐项结果与计数。

use serde::{Deserialize, Serialize};

use crate::{
    AnnotateRun, AssetId, BatchId, CollectionId, DescriptionRunSpec, DomainError,
    EquivalenceGroupId, ExportId, JobId, OutputStatus, RegionRunSpec, RunId, TermId, Timestamp,
    UploadSessionId,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobKind {
    Import,
    TrashPurge,
    Annotate,
    /// 抽检批次通过后把未抽中的成员升为 sampled
    ReviewPromote,
    /// 撤销已通过的批次：仍因它处于 sampled 的成员回到 draft
    ReviewRevoke,
    /// 「统一资源库中的词条记录」：把基准中组内其它资源库词条改写为代表词条
    TermUnify,
    /// 编译一个运行（构建 × 目标）的全部快照条目
    Compile,
    /// 把一个运行的产物导出到服务器目录
    Export,
    /// 自动获取运行库或模型（内置清单中的一项）
    Fetch,
}

impl JobKind {
    pub const ALL: [JobKind; 9] = [
        Self::Import,
        Self::TrashPurge,
        Self::Annotate,
        Self::ReviewPromote,
        Self::ReviewRevoke,
        Self::TermUnify,
        Self::Compile,
        Self::Export,
        Self::Fetch,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::TrashPurge => "trash_purge",
            Self::Annotate => "annotate",
            Self::ReviewPromote => "review_promote",
            Self::ReviewRevoke => "review_revoke",
            Self::TermUnify => "term_unify",
            Self::Compile => "compile",
            Self::Export => "export",
            Self::Fetch => "fetch",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 被取消后可以重试：继续处理剩余的项（契约 `Job.retryable`：compile、export 与 annotate；
    /// 远程标注要花钱，重新选择资源再跑会重复已完成的部分）。
    pub fn resumable_after_cancel(self) -> bool {
        matches!(self, Self::Compile | Self::Export | Self::Annotate)
    }

    /// 能否取消（契约 `cancelJob`）：批次的升级与撤销任务执行批次已经做出的决定，不能取消。
    pub fn cancellable(self) -> bool {
        !matches!(self, Self::ReviewPromote | Self::ReviewRevoke)
    }

    /// 两类任务不能同时执行：
    /// - 清空回收站与一切任务互斥（它删除 CAS 文件、资源行与基准）；
    /// - 标注任务之间互斥（同一时间只有一个在推理）；标注与导入不互斥。
    ///
    /// 批次的升级与撤销任务、统一任务与其它任务（除清空回收站）不互斥：每个资源在它自己的写事务中按当前数据
    /// 判断与改写（统一与同一组的另一个统一在提交时就互斥，见 `App::unify_terms`）。
    pub fn exclusive_with(self, other: JobKind) -> bool {
        self == Self::TrashPurge
            || other == Self::TrashPurge
            || (self == Self::Annotate && other == Self::Annotate)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
}

impl JobStatus {
    pub const ALL: [JobStatus; 5] = [
        Self::Queued,
        Self::Running,
        Self::Done,
        Self::Failed,
        Self::Cancelled,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }

    pub fn is_finished(self) -> bool {
        matches!(self, Self::Done | Self::Failed | Self::Cancelled)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ItemStatus {
    Pending,
    Done,
    Failed,
    Skipped,
}

impl ItemStatus {
    pub const ALL: [ItemStatus; 4] = [Self::Pending, Self::Done, Self::Failed, Self::Skipped];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResourceClass {
    Cpu,
    Gpu,
    Net,
    Llm,
}

impl ResourceClass {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Cpu => "cpu",
            Self::Gpu => "gpu",
            Self::Net => "net",
            Self::Llm => "llm",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "cpu" => Some(Self::Cpu),
            "gpu" => Some(Self::Gpu),
            "net" => Some(Self::Net),
            "llm" => Some(Self::Llm),
            _ => None,
        }
    }
}

/// 契约 `ErrorCode`。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorCode {
    Unauthorized,
    Forbidden,
    PathNotAllowed,
    NotFound,
    InvalidRequest,
    Conflict,
    PayloadTooLarge,
    UnsupportedMedia,
    MediaTooLarge,
    RevisionConflict,
    TermExists,
    NearDuplicate,
    ModelUnavailable,
    /// 自动获取：所有来源都无法完成下载
    NetworkError,
    /// 自动获取：所有来源都失败，且至少一个来源下载到的内容与内置的哈希不符
    ChecksumMismatch,
    /// LLM 提供方不存在、凭据缺失，或连不上、超时、5xx、鉴权失败
    LlmUnavailable,
    /// 区域提供方不存在、凭据缺失、`/info` 失败，或连不上、超时、5xx、鉴权失败
    RegionUnavailable,
    /// 远程提供方的输出无法解析或不合格（LLM 已追问修复一次）
    ProviderOutputInvalid,
    /// 模型拒绝回答，或远程提供方以其它 4xx 拒绝请求
    ProviderRefused,
    /// 标注任务开始执行时，画面描述引用的提示词预设已被删除（任务整体失败，不可重试）
    PromptNotFound,
    Internal,
}

impl ErrorCode {
    /// 只取决于内容本身的失败：同样的内容再处理一次仍会失败，这类失败项不可重试（契约 `Job.retryable`）。
    /// 上传的暂存文件不会改变，这类失败的上传项也不保留暂存文件。
    pub const CONTENT_ERRORS: [ErrorCode; 2] = [Self::UnsupportedMedia, Self::MediaTooLarge];

    pub fn is_content_error(self) -> bool {
        Self::CONTENT_ERRORS.contains(&self)
    }

    /// 来自某个远程提供方的错误：任务与任务项的错误中带上出错的提供方（`JobError.provider`）。
    pub const REMOTE_PROVIDER_ERRORS: [ErrorCode; 4] = [
        Self::LlmUnavailable,
        Self::RegionUnavailable,
        Self::ProviderOutputInvalid,
        Self::ProviderRefused,
    ];

    pub fn is_remote_provider_error(self) -> bool {
        Self::REMOTE_PROVIDER_ERRORS.contains(&self)
    }

    /// 契约中的名字（`snake_case`）。
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Unauthorized => "unauthorized",
            Self::Forbidden => "forbidden",
            Self::PathNotAllowed => "path_not_allowed",
            Self::NotFound => "not_found",
            Self::InvalidRequest => "invalid_request",
            Self::Conflict => "conflict",
            Self::PayloadTooLarge => "payload_too_large",
            Self::UnsupportedMedia => "unsupported_media",
            Self::MediaTooLarge => "media_too_large",
            Self::RevisionConflict => "revision_conflict",
            Self::TermExists => "term_exists",
            Self::NearDuplicate => "near_duplicate",
            Self::ModelUnavailable => "model_unavailable",
            Self::NetworkError => "network_error",
            Self::ChecksumMismatch => "checksum_mismatch",
            Self::LlmUnavailable => "llm_unavailable",
            Self::RegionUnavailable => "region_unavailable",
            Self::ProviderOutputInvalid => "provider_output_invalid",
            Self::ProviderRefused => "provider_refused",
            Self::PromptNotFound => "prompt_not_found",
            Self::Internal => "internal",
        }
    }
}

/// 某类任务中不可重试的失败项错误码（契约 `Job.retryable`）：
/// - 只取决于内容的失败（重试结果不会改变）；
/// - 标注任务中资源已不存在或已移入回收站（not_found）；
/// - 标注任务中写入基准时内容校验失败（invalid_request）、模型拒绝回答或远程提供方以 4xx 拒绝（provider_refused）；
/// - 统一任务中现有内容按当前规则不再合法（invalid_request）。
pub fn non_retryable_item_errors(kind: JobKind) -> &'static [ErrorCode] {
    match kind {
        JobKind::Annotate => &[
            ErrorCode::UnsupportedMedia,
            ErrorCode::MediaTooLarge,
            ErrorCode::NotFound,
            ErrorCode::InvalidRequest,
            ErrorCode::ProviderRefused,
        ],
        JobKind::TermUnify => &[
            ErrorCode::UnsupportedMedia,
            ErrorCode::MediaTooLarge,
            ErrorCode::InvalidRequest,
        ],
        // C1 断言失败是实现错误（internal），重试结果不会改变
        JobKind::Compile => &[
            ErrorCode::UnsupportedMedia,
            ErrorCode::MediaTooLarge,
            ErrorCode::Internal,
        ],
        JobKind::Import
        | JobKind::TrashPurge
        | JobKind::ReviewPromote
        | JobKind::ReviewRevoke
        | JobKind::Export
        | JobKind::Fetch => &ErrorCode::CONTENT_ERRORS,
    }
}

/// 该类任务中这个错误码的失败项是否可以重试。
pub fn item_error_retryable(kind: JobKind, code: ErrorCode) -> bool {
    !non_retryable_item_errors(kind).contains(&code)
}

/// SQL 条件：任务项的错误（`job_items.error`，JobError 的 JSON）可以重试。`kind_column` 为任务类型列
/// （`jobs.kind`）。存储层（重试时重置）与查询层（`Job.retryable`）共用，保证两边判断一致。
pub fn retryable_item_error_sql(kind_column: &str, error_column: &str) -> String {
    let cases: Vec<String> = JobKind::ALL
        .iter()
        .map(|k| {
            let codes: Vec<String> = non_retryable_item_errors(*k)
                .iter()
                .map(|c| format!("'{}'", c.as_str()))
                .collect();
            format!(
                "WHEN '{}' THEN json_extract({error_column}, '$.code') NOT IN ({})",
                k.as_str(),
                codes.join(", ")
            )
        })
        .collect();
    format!(
        "({error_column} IS NULL OR CASE {kind_column} {} ELSE 1 END)",
        cases.join(" ")
    )
}

/// 任务或任务项的错误（契约 `JobError`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JobError {
    pub code: ErrorCode,
    pub message: String,
    /// 出错的远程提供方（`llm:<提供方>/<模型 key>`、`region:<名称>`）：只在来自远程提供方的错误
    /// （[`ErrorCode::REMOTE_PROVIDER_ERRORS`]）中出现，其它错误不带这个字段
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub provider: Option<String>,
}

impl JobError {
    /// 不来自远程提供方的错误。
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        debug_assert!(
            !code.is_remote_provider_error(),
            "{code:?} must name the provider (JobError::remote)"
        );
        Self {
            code,
            message: message.into(),
            provider: None,
        }
    }

    /// 来自远程提供方的错误（`code` 为 [`ErrorCode::REMOTE_PROVIDER_ERRORS`] 之一），带上出错的提供方。
    pub fn remote(
        code: ErrorCode,
        provider: impl Into<String>,
        message: impl Into<String>,
    ) -> Self {
        debug_assert!(
            code.is_remote_provider_error(),
            "{code:?} is not a remote provider error"
        );
        Self {
            code,
            message: message.into(),
            provider: Some(provider.into()),
        }
    }
}

/// 任务参数，持久化在 `jobs.params_json`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobParams {
    Import {
        source: ImportSource,
        collection_id: Option<CollectionId>,
    },
    TrashPurge,
    /// 对资源运行标注提供方；任务项在提交时生成（每个资源一项）
    Annotate {
        /// WD14 的运行
        runs: Vec<AnnotateRun>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        region: Option<RegionRunSpec>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<DescriptionRunSpec>,
    },
    /// 批次通过后的升级；任务项（每个未抽中的成员一项）在开始时生成
    ReviewPromote {
        batch_id: BatchId,
    },
    /// 批次撤销后的降级；任务项（每个升级过的成员一项）在开始时生成
    ReviewRevoke {
        batch_id: BatchId,
    },
    /// 统一资源库中的词条记录：基准中 `others`（提交时组中其它资源库词条）改写为 `representative`；
    /// 任务项（每个含有 `others` 的资源一项）在开始时生成
    TermUnify {
        group_id: EquivalenceGroupId,
        representative: TermId,
        others: Vec<TermId>,
    },
    /// 编译一个运行；任务项（每个快照条目一项）在开始时生成
    Compile {
        run_id: RunId,
    },
    /// 导出到服务器目录；任务项（每个 ok / patched 的产物一项，jsonl 另有最后的 metadata.jsonl）在开始时生成
    Export {
        export_id: ExportId,
    },
    /// 获取内置清单中的一项；任务项（每个要下载的文件一项）在开始时生成。`source` 为请求中先尝试的来源
    Fetch {
        item_id: String,
        source: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ImportSource {
    /// 服务器本地路径（已解析为绝对路径）
    Paths { paths: Vec<String>, recursive: bool },
    /// 浏览器上传
    Upload { session_id: UploadSessionId },
}

impl JobParams {
    pub fn kind(&self) -> JobKind {
        match self {
            Self::Import { .. } => JobKind::Import,
            Self::TrashPurge => JobKind::TrashPurge,
            Self::Annotate { .. } => JobKind::Annotate,
            Self::ReviewPromote { .. } => JobKind::ReviewPromote,
            Self::ReviewRevoke { .. } => JobKind::ReviewRevoke,
            Self::TermUnify { .. } => JobKind::TermUnify,
            Self::Compile { .. } => JobKind::Compile,
            Self::Export { .. } => JobKind::Export,
            Self::Fetch { .. } => JobKind::Fetch,
        }
    }

    /// 批次任务所属的批次。
    pub fn review_batch(&self) -> Option<BatchId> {
        match self {
            Self::ReviewPromote { batch_id } | Self::ReviewRevoke { batch_id } => Some(*batch_id),
            _ => None,
        }
    }
}

/// 结束后的结构化结果（契约 `JobResult`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum JobResult {
    Import {
        added: u64,
        duplicates: u64,
        failed: u64,
    },
    TrashPurge {
        purged: u64,
    },
    Annotate {
        auto_filled: u64,
        proposed: u64,
        unchanged: u64,
        failed: u64,
        /// 因自动填充而新建的资源库词条数
        new_terms: u64,
    },
    /// 契约 `ReviewBatchJobResult`
    ReviewPromote {
        changed: u64,
        skipped: u64,
    },
    ReviewRevoke {
        changed: u64,
        skipped: u64,
    },
    /// 契约 `TermUnifyResult`
    TermUnify {
        rewritten: u64,
        skipped: u64,
    },
    /// 契约 `CompileResult`
    Compile {
        ok: u64,
        patched: u64,
        skipped: u64,
        cache_hits: u64,
        patch_stale: u64,
        failed: u64,
    },
    /// 契约 `ExportResult`
    Export {
        exported: u64,
        skipped: u64,
        failed: u64,
    },
    /// 契约 `FetchResult`
    Fetch {
        item_id: String,
        version: String,
        source: String,
        downloaded: u64,
        path: String,
    },
}

/// 编译任务的计数（契约 `CompileResult`）：`skipped` 为各跳过原因之和（被跳过的产物，不是取消时跳过的项）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct CompileCounts {
    pub ok: u64,
    pub patched: u64,
    pub skipped: u64,
    pub cache_hits: u64,
    pub patch_stale: u64,
}

/// 导出任务的计数（契约 `ExportResult`）：`skipped` 为资源已被清除而跳过的产物（不是取消时跳过的项）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct ExportCounts {
    pub exported: u64,
    pub skipped: u64,
}

/// 获取任务的状态（契约 `FetchResult` 与按字节计的进度）。任务的 `done` / `total` 为字节数（契约 `JobProgress`），
/// 这里是结果中的其余字段与估计剩余时间用的速率。
#[derive(Clone, PartialEq, Debug, Default, Serialize, Deserialize)]
pub struct FetchProgress {
    pub item_id: String,
    /// 运行库的版本号或模型的 revision
    pub version: String,
    /// 安装位置的绝对路径
    pub path: String,
    /// 最近一次使用（下载完成或正在下载）的来源根地址；还没有开始下载时为空串
    pub source: String,
    /// 本任务实际经网络下载的字节数（不含续传前已有的部分）：每次执行（重试、重启后的续跑）重新计数
    pub downloaded: u64,
    /// 最近的下载速率（字节 / 秒），用于估计剩余时间；没有下载时为 None
    pub rate: Option<f64>,
    /// 最近一次收到数据的时间：停滞（较长时间没有新数据）时不估计剩余时间
    #[serde(default)]
    pub received_at: Option<Timestamp>,
}

impl FetchProgress {
    /// 没有下载在进行（完成、失败、重试前）：不再估计剩余时间。
    pub fn clear_rate(&mut self) {
        self.rate = None;
        self.received_at = None;
    }
}

/// 编译一个快照条目的结果（计入任务的 `CompileCounts`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct CompiledItem {
    pub status: OutputStatus,
    pub cache_hit: bool,
    /// 修补过期、产物使用编译结果
    pub patch_stale: bool,
}

/// 统一任务的计数（契约 `TermUnifyResult`）：`rewritten` 为产生了 term_unify 修订的基准，`skipped` 为处理时已
/// 不含需要改写的词条的基准（含已被清除的资源；不含取消任务时跳过的项）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct UnifyCounts {
    pub rewritten: u64,
    pub skipped: u64,
}

/// 批次任务的成员计数（契约 `ReviewBatchJobResult`）：`changed` 为升为 sampled（或撤销时回到 draft）的成员，
/// `skipped` 为不符合条件而没有处理的成员（不含取消任务时跳过的项）。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct ReviewCounts {
    pub changed: u64,
    pub skipped: u64,
}

/// 标注一个资源的结果，按「资源 × 提议类型」计数。
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub struct AnnotateCounts {
    pub auto_filled: u64,
    pub proposed: u64,
    pub unchanged: u64,
    /// 自动填充时新建的资源库词条（分类取自模型的参考词库，不在其中的为 unknown）
    pub new_terms: u64,
}

/// 单项处理成功时的结果分类，用于累计任务结果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ItemOutcome {
    /// 新增资源
    Added,
    /// 内容已存在，只合并了来源
    Duplicate,
    /// 已从回收站清除
    Purged,
    /// 已标注
    Annotated(AnnotateCounts),
    /// 批次成员已升为 sampled（或撤销时回到 draft）
    ReviewChanged,
    /// 基准中的词条已统一为代表词条
    Unified,
    /// 快照条目已编译（产物可能是被跳过的）
    Compiled(CompiledItem),
    /// 导出了一个产物的文件（或最后的 metadata.jsonl）
    Exported,
    /// 资源已被清除，没有导出（计入 `ExportResult.skipped`；任务项本身已处理）
    ExportSkipped,
    /// 写出了 metadata.jsonl（不计入产物数）
    ExportMetadata,
    /// 下载并校验了一个文件（获取任务按字节计数，不计入项数）
    Fetched,
}

/// 单项的处理结果。
#[derive(Clone, Debug, PartialEq)]
pub enum ItemResult {
    Done {
        outcome: ItemOutcome,
        asset_id: Option<AssetId>,
    },
    Failed(JobError),
    Skipped,
}

impl ItemResult {
    pub fn status(&self) -> ItemStatus {
        match self {
            Self::Done { .. } => ItemStatus::Done,
            Self::Failed(_) => ItemStatus::Failed,
            Self::Skipped => ItemStatus::Skipped,
        }
    }
}

/// 任务项（契约 `JobItem`），`key` 在任务内唯一。
#[derive(Clone, Debug, PartialEq)]
pub struct JobItem {
    pub key: String,
    pub label: String,
}

/// 取消请求的效果。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CancelEffect {
    /// queued：立即变为 cancelled
    Immediate,
    /// running：当前项处理完后变为 cancelled
    Deferred,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Job {
    pub id: JobId,
    pub params: JobParams,
    pub resource_class: ResourceClass,
    pub status: JobStatus,
    /// 任务对象的数据标签（目录路径、集合名）
    pub subject: Option<String>,
    /// 未知时为 None（例如目录仍在扫描）
    pub total: Option<u64>,
    pub done: u64,
    pub failed: u64,
    pub skipped: u64,
    pub added: u64,
    pub duplicates: u64,
    pub purged: u64,
    /// 标注任务的计数
    pub annotate: AnnotateCounts,
    /// 批次任务的成员计数
    pub review: ReviewCounts,
    /// 统一任务的计数
    pub unify: UnifyCounts,
    /// 编译任务的计数
    pub compile: CompileCounts,
    /// 导出任务的计数
    pub export: ExportCounts,
    /// 获取任务的状态（其它任务为默认值）
    pub fetch: FetchProgress,
    /// status=failed 时的整体错误
    pub error: Option<JobError>,
    pub cancel_requested: bool,
    /// 上传会话 finish 之前为 true：状态为 queued，但不参与排队
    pub held: bool,
    /// 任务项是否已经生成（目录扫描完成、回收站清单已确定）
    pub planned: bool,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
}

impl Job {
    pub fn new(id: JobId, params: JobParams, subject: Option<String>, now: Timestamp) -> Self {
        Self {
            id,
            params,
            resource_class: ResourceClass::Cpu,
            status: JobStatus::Queued,
            subject,
            total: None,
            done: 0,
            failed: 0,
            skipped: 0,
            added: 0,
            duplicates: 0,
            purged: 0,
            annotate: AnnotateCounts::default(),
            review: ReviewCounts::default(),
            unify: UnifyCounts::default(),
            compile: CompileCounts::default(),
            export: ExportCounts::default(),
            fetch: FetchProgress::default(),
            error: None,
            cancel_requested: false,
            held: false,
            planned: false,
            created_at: now,
            started_at: None,
            finished_at: None,
        }
    }

    pub fn kind(&self) -> JobKind {
        self.params.kind()
    }

    /// 已处理的项数（不含 pending）。
    pub fn processed(&self) -> u64 {
        self.done + self.failed + self.skipped
    }

    pub fn start(&mut self, now: Timestamp) -> Result<(), DomainError> {
        if self.status != JobStatus::Queued || self.held {
            return Err(DomainError::Conflict(format!(
                "job {} is not runnable",
                self.id
            )));
        }
        self.status = JobStatus::Running;
        self.started_at.get_or_insert(now);
        Ok(())
    }

    /// 进程重启：running 改回 queued，续跑未完成项。
    pub fn requeue(&mut self) {
        if self.status == JobStatus::Running {
            self.status = JobStatus::Queued;
        }
    }

    /// 任务项已生成。
    pub fn plan(&mut self, total: u64) {
        self.planned = true;
        self.total = Some(total);
    }

    /// 取消（契约 `cancelJob`）：queued 立即结束，running 在当前项处理完后结束，已结束的 409。review_promote 与
    /// review_revoke 不能取消（409）：它们执行批次已经做出的决定，中途停止会让批次与成员的状态不一致。
    pub fn request_cancel(&mut self, now: Timestamp) -> Result<CancelEffect, DomainError> {
        if !self.kind().cancellable() {
            return Err(DomainError::Conflict(format!(
                "{} jobs cannot be cancelled: they carry out a decision the review batch has made",
                self.kind().as_str()
            )));
        }
        match self.status {
            JobStatus::Queued => {
                self.status = JobStatus::Cancelled;
                self.held = false;
                self.finished_at = Some(now);
                Ok(CancelEffect::Immediate)
            }
            JobStatus::Running => {
                self.cancel_requested = true;
                Ok(CancelEffect::Deferred)
            }
            _ => Err(DomainError::Conflict(format!(
                "job {} has already finished",
                self.id
            ))),
        }
    }

    /// 剩余的 pending 项被标记为 skipped。获取任务按字节计数（契约 `JobProgress`），跳过的项不计入。
    pub fn skip_pending(&mut self, count: u64) {
        if self.kind() != JobKind::Fetch {
            self.skipped += count;
        }
    }

    /// 整体失败可以重试：因提示词预设已被删除（prompt_not_found）而失败的不行（契约 `Job.retryable`）。
    pub fn retryable_failure(&self) -> bool {
        !self
            .error
            .as_ref()
            .is_some_and(|e| e.code == ErrorCode::PromptNotFound)
    }

    /// 重试：有失败项的已结束任务、整体失败的任务（因 prompt_not_found 失败的除外），或被取消的 compile 与
    /// export 任务（继续处理剩余的项）。调用方负责把失败项（以及被取消的 compile / export 任务跳过的项）置回 pending。
    pub fn retry(&mut self) -> Result<(), DomainError> {
        let allowed = match self.status {
            // 预设已被删除：重试的结果不会改变
            JobStatus::Failed => self.retryable_failure(),
            JobStatus::Cancelled if self.kind().resumable_after_cancel() => true,
            JobStatus::Done | JobStatus::Cancelled => self.failed > 0,
            JobStatus::Queued | JobStatus::Running => false,
        };
        if !allowed {
            return Err(DomainError::Conflict(format!(
                "job {} has nothing to retry",
                self.id
            )));
        }
        self.status = JobStatus::Queued;
        self.failed = 0;
        self.error = None;
        self.cancel_requested = false;
        self.started_at = None;
        self.finished_at = None;
        Ok(())
    }

    pub fn record(&mut self, result: &ItemResult) {
        match result {
            ItemResult::Done { outcome, .. } => {
                self.done += 1;
                match outcome {
                    ItemOutcome::Added => self.added += 1,
                    ItemOutcome::Duplicate => self.duplicates += 1,
                    ItemOutcome::Purged => self.purged += 1,
                    ItemOutcome::Annotated(c) => {
                        self.annotate.auto_filled += c.auto_filled;
                        self.annotate.proposed += c.proposed;
                        self.annotate.unchanged += c.unchanged;
                        self.annotate.new_terms += c.new_terms;
                    }
                    ItemOutcome::ReviewChanged => self.review.changed += 1,
                    ItemOutcome::Unified => self.unify.rewritten += 1,
                    ItemOutcome::Compiled(c) => {
                        match c.status {
                            OutputStatus::Ok => self.compile.ok += 1,
                            OutputStatus::Patched => self.compile.patched += 1,
                            OutputStatus::Skipped => self.compile.skipped += 1,
                        }
                        self.compile.cache_hits += u64::from(c.cache_hit);
                        self.compile.patch_stale += u64::from(c.patch_stale);
                    }
                    ItemOutcome::Exported => self.export.exported += 1,
                    ItemOutcome::ExportSkipped => self.export.skipped += 1,
                    ItemOutcome::ExportMetadata | ItemOutcome::Fetched => {}
                }
            }
            ItemResult::Failed(_) => self.failed += 1,
            ItemResult::Skipped => self.skipped += 1,
        }
    }

    /// 批次任务中不符合条件的成员：任务项记为 skipped，并计入结果的 `skipped`。
    pub fn record_review_skip(&mut self) {
        self.record(&ItemResult::Skipped);
        self.review.skipped += 1;
    }

    /// 统一任务中已不含需要改写的词条的基准：任务项记为 skipped，并计入结果的 `skipped`。
    pub fn record_unify_skip(&mut self) {
        self.record(&ItemResult::Skipped);
        self.unify.skipped += 1;
    }

    /// 没有剩余项，或者收到取消请求后结束。
    pub fn finish(&mut self, now: Timestamp) {
        self.status = if self.cancel_requested {
            JobStatus::Cancelled
        } else {
            JobStatus::Done
        };
        self.cancel_requested = false;
        self.finished_at = Some(now);
    }

    pub fn fail(&mut self, error: JobError, now: Timestamp) {
        self.status = JobStatus::Failed;
        self.error = Some(error);
        self.cancel_requested = false;
        self.finished_at = Some(now);
    }

    pub fn result(&self) -> Option<JobResult> {
        if !self.status.is_finished() {
            return None;
        }
        // fetch 的结果描述一次完成的安装（来源、安装位置）：失败与取消时没有结果
        if self.kind() == JobKind::Fetch && self.status != JobStatus::Done {
            return None;
        }
        Some(match self.kind() {
            JobKind::Import => JobResult::Import {
                added: self.added,
                duplicates: self.duplicates,
                failed: self.failed,
            },
            JobKind::TrashPurge => JobResult::TrashPurge {
                purged: self.purged,
            },
            JobKind::Annotate => JobResult::Annotate {
                auto_filled: self.annotate.auto_filled,
                proposed: self.annotate.proposed,
                unchanged: self.annotate.unchanged,
                failed: self.failed,
                new_terms: self.annotate.new_terms,
            },
            JobKind::ReviewPromote => JobResult::ReviewPromote {
                changed: self.review.changed,
                skipped: self.review.skipped,
            },
            JobKind::ReviewRevoke => JobResult::ReviewRevoke {
                changed: self.review.changed,
                skipped: self.review.skipped,
            },
            JobKind::TermUnify => JobResult::TermUnify {
                rewritten: self.unify.rewritten,
                skipped: self.unify.skipped,
            },
            JobKind::Compile => JobResult::Compile {
                ok: self.compile.ok,
                patched: self.compile.patched,
                skipped: self.compile.skipped,
                cache_hits: self.compile.cache_hits,
                patch_stale: self.compile.patch_stale,
                failed: self.failed,
            },
            JobKind::Export => JobResult::Export {
                exported: self.export.exported,
                skipped: self.export.skipped,
                failed: self.failed,
            },
            JobKind::Fetch => JobResult::Fetch {
                item_id: self.fetch.item_id.clone(),
                version: self.fetch.version.clone(),
                source: self.fetch.source.clone(),
                downloaded: self.fetch.downloaded,
                path: self.fetch.path.clone(),
            },
        })
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum UploadState {
    Open,
    Finished,
    Cancelled,
}

impl UploadState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Finished => "finished",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "open" => Some(Self::Open),
            "finished" => Some(Self::Finished),
            "cancelled" => Some(Self::Cancelled),
            _ => None,
        }
    }
}

/// 会话空闲（自创建或最近一批上传起）超过 1 小时仍未 finish，则自动取消。
pub const UPLOAD_IDLE_TIMEOUT_MS: i64 = 60 * 60 * 1000;

/// 浏览器上传会话：一次用户导入动作对应一个会话和一个任务。
#[derive(Clone, Debug, PartialEq)]
pub struct UploadSession {
    pub id: UploadSessionId,
    pub job_id: JobId,
    pub state: UploadState,
    pub created_at: Timestamp,
    pub last_activity_at: Timestamp,
}

impl UploadSession {
    pub fn is_expired(&self, now: Timestamp) -> bool {
        self.state == UploadState::Open
            && now.unix_millis() - self.last_activity_at.unix_millis() > UPLOAD_IDLE_TIMEOUT_MS
    }

    /// 接收文件前的检查：会话必须仍然打开。
    pub fn ensure_open(&self, now: Timestamp) -> Result<(), DomainError> {
        if self.state != UploadState::Open || self.is_expired(now) {
            return Err(DomainError::Conflict(format!(
                "upload session {} is not open",
                self.id
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> Job {
        Job::new(
            JobId(ulid::Ulid(1)),
            JobParams::TrashPurge,
            None,
            Timestamp::from_unix_millis(0),
        )
    }

    fn t(ms: i64) -> Timestamp {
        Timestamp::from_unix_millis(ms)
    }

    #[test]
    fn cancel_queued_is_immediate_running_is_deferred() {
        let mut j = job();
        assert_eq!(j.request_cancel(t(1)).unwrap(), CancelEffect::Immediate);
        assert_eq!(j.status, JobStatus::Cancelled);
        assert!(j.request_cancel(t(2)).is_err());

        let mut j = job();
        j.start(t(1)).unwrap();
        assert_eq!(j.request_cancel(t(2)).unwrap(), CancelEffect::Deferred);
        assert_eq!(j.status, JobStatus::Running);
        j.finish(t(3));
        assert_eq!(j.status, JobStatus::Cancelled);
    }

    /// 批次任务不能取消（契约 `cancelJob`），无论排队、执行中还是已结束；状态不变。
    #[test]
    fn review_batch_jobs_cannot_be_cancelled() {
        let batch_id = crate::BatchId(ulid::Ulid(7));
        for params in [
            JobParams::ReviewPromote { batch_id },
            JobParams::ReviewRevoke { batch_id },
        ] {
            assert!(!params.kind().cancellable());
            let mut j = Job::new(JobId(ulid::Ulid(1)), params, None, t(0));
            assert!(matches!(
                j.request_cancel(t(1)),
                Err(DomainError::Conflict(_))
            ));
            assert_eq!((j.status, j.cancel_requested), (JobStatus::Queued, false));
            j.start(t(2)).unwrap();
            assert!(j.request_cancel(t(3)).is_err());
            assert_eq!((j.status, j.cancel_requested), (JobStatus::Running, false));
        }
        for kind in JobKind::ALL {
            assert_eq!(
                kind.cancellable(),
                !matches!(kind, JobKind::ReviewPromote | JobKind::ReviewRevoke),
                "{kind:?}"
            );
        }
    }

    #[test]
    fn held_jobs_do_not_start() {
        let mut j = job();
        j.held = true;
        assert!(j.start(t(1)).is_err());
        j.held = false;
        j.start(t(1)).unwrap();
        assert_eq!(j.started_at, Some(t(1)));
        j.requeue();
        j.start(t(5)).unwrap();
        assert_eq!(j.started_at, Some(t(1)), "续跑保留首次开始时间");
    }

    #[test]
    fn retry_rules() {
        let mut j = job();
        assert!(j.retry().is_err(), "queued");
        j.start(t(1)).unwrap();
        assert!(j.retry().is_err(), "running");
        j.record(&ItemResult::Done {
            outcome: ItemOutcome::Purged,
            asset_id: None,
        });
        j.finish(t(2));
        assert!(j.retry().is_err(), "done without failures");

        j.status = JobStatus::Running;
        j.record(&ItemResult::Failed(JobError::new(ErrorCode::Internal, "x")));
        j.finish(t(3));
        assert_eq!(j.failed, 1);
        j.retry().unwrap();
        assert_eq!(
            (j.status, j.failed, j.done, j.finished_at),
            (JobStatus::Queued, 0, 1, None)
        );

        let mut j = job();
        j.start(t(1)).unwrap();
        j.fail(JobError::new(ErrorCode::NotFound, "gone"), t(2));
        j.retry().unwrap();
        assert_eq!(j.status, JobStatus::Queued);
        assert!(j.error.is_none());

        // 提示词预设已被删除：整体失败不可重试
        let mut j = job();
        j.start(t(1)).unwrap();
        j.fail(
            JobError::new(ErrorCode::PromptNotFound, "preset deleted"),
            t(2),
        );
        assert!(!j.retryable_failure());
        assert!(j.retry().is_err());
        assert_eq!(j.status, JobStatus::Failed);
    }

    #[test]
    fn result_only_when_finished() {
        let mut j = Job::new(
            JobId(ulid::Ulid(2)),
            JobParams::Import {
                source: ImportSource::Paths {
                    paths: vec!["/x".into()],
                    recursive: true,
                },
                collection_id: None,
            },
            None,
            t(0),
        );
        assert!(j.result().is_none());
        j.start(t(1)).unwrap();
        j.record(&ItemResult::Done {
            outcome: ItemOutcome::Added,
            asset_id: None,
        });
        j.record(&ItemResult::Done {
            outcome: ItemOutcome::Duplicate,
            asset_id: None,
        });
        j.record(&ItemResult::Failed(JobError::new(
            ErrorCode::UnsupportedMedia,
            "gif",
        )));
        j.finish(t(2));
        assert_eq!(
            j.result(),
            Some(JobResult::Import {
                added: 1,
                duplicates: 1,
                failed: 1
            })
        );
        assert_eq!(
            serde_json::to_value(j.result().unwrap()).unwrap(),
            serde_json::json!({"kind": "import", "added": 1, "duplicates": 1, "failed": 1})
        );
    }

    /// 批次任务：成员计数与契约 `ReviewBatchJobResult` 的形状；参数按 kind 序列化。
    #[test]
    fn review_job_counts_and_result() {
        let batch = BatchId(ulid::Ulid(7));
        let mut j = Job::new(
            JobId(ulid::Ulid(3)),
            JobParams::ReviewPromote { batch_id: batch },
            Some("第一批".into()),
            t(0),
        );
        assert_eq!(j.kind(), JobKind::ReviewPromote);
        assert_eq!(j.params.review_batch(), Some(batch));
        j.start(t(1)).unwrap();
        j.record(&ItemResult::Done {
            outcome: ItemOutcome::ReviewChanged,
            asset_id: None,
        });
        j.record_review_skip();
        // 批次任务不能取消；按项跳过（skip_pending）的计数规则与其它任务相同，只计入 progress
        assert!(j.request_cancel(t(2)).is_err());
        j.skip_pending(3);
        j.finish(t(3));
        assert_eq!((j.done, j.skipped), (1, 4), "跳过的待处理项只计入 progress");
        assert_eq!(
            serde_json::to_value(j.result().unwrap()).unwrap(),
            serde_json::json!({"kind": "review_promote", "changed": 1, "skipped": 1})
        );
        let revoke = JobParams::ReviewRevoke { batch_id: batch };
        assert_eq!(
            serde_json::to_value(&revoke).unwrap(),
            serde_json::json!({"kind": "review_revoke", "batch_id": "00000000000000000000000007"})
        );
        assert!(!JobKind::ReviewPromote.exclusive_with(JobKind::Annotate));
        assert!(JobKind::ReviewRevoke.exclusive_with(JobKind::TrashPurge));
        for k in JobKind::ALL {
            assert_eq!(JobKind::parse(k.as_str()), Some(k));
        }
    }

    /// 统一任务：计数与契约 `TermUnifyResult` 的形状；内容校验失败的项不可重试；参数按 kind 序列化。
    #[test]
    fn unify_job_counts_and_result() {
        let params = JobParams::TermUnify {
            group_id: EquivalenceGroupId(ulid::Ulid(9)),
            representative: TermId(1),
            others: vec![TermId(2), TermId(3)],
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            serde_json::json!({"kind": "term_unify", "group_id": "00000000000000000000000009",
                               "representative": 1, "others": [2, 3]})
        );
        let mut j = Job::new(JobId(ulid::Ulid(3)), params, Some("long_hair".into()), t(0));
        assert_eq!(j.kind(), JobKind::TermUnify);
        assert_eq!(j.params.review_batch(), None);
        j.start(t(1)).unwrap();
        for _ in 0..2 {
            j.record(&ItemResult::Done {
                outcome: ItemOutcome::Unified,
                asset_id: None,
            });
        }
        j.record_unify_skip();
        j.record(&ItemResult::Failed(JobError::new(
            ErrorCode::InvalidRequest,
            "x",
        )));
        j.finish(t(2));
        assert_eq!((j.done, j.skipped, j.failed), (2, 1, 1));
        assert_eq!(
            serde_json::to_value(j.result().unwrap()).unwrap(),
            serde_json::json!({"kind": "term_unify", "rewritten": 2, "skipped": 1})
        );
        assert!(!item_error_retryable(
            JobKind::TermUnify,
            ErrorCode::InvalidRequest
        ));
        assert!(item_error_retryable(
            JobKind::TermUnify,
            ErrorCode::Internal
        ));
        assert!(!JobKind::TermUnify.exclusive_with(JobKind::TermUnify));
        assert!(!JobKind::TermUnify.exclusive_with(JobKind::ReviewPromote));
        assert!(JobKind::TermUnify.exclusive_with(JobKind::TrashPurge));
    }

    /// 获取任务：按字节计数，取消时跳过的项不计入；结果的形状同契约 `FetchResult`；被取消后不可重试。
    #[test]
    fn fetch_job_counts_and_result() {
        let params = JobParams::Fetch {
            item_id: "wd-vit-tagger-v3".into(),
            source: Some("https://hf-mirror.com".into()),
        };
        assert_eq!(
            serde_json::to_value(&params).unwrap(),
            serde_json::json!({"kind": "fetch", "item_id": "wd-vit-tagger-v3", "source": "https://hf-mirror.com"})
        );
        let mut j = Job::new(
            JobId(ulid::Ulid(5)),
            params,
            Some("wd-vit-tagger-v3".into()),
            t(0),
        );
        assert_eq!(j.kind(), JobKind::Fetch);
        assert!(j.kind().cancellable());
        assert!(!j.kind().resumable_after_cancel());
        assert!(!JobKind::Fetch.exclusive_with(JobKind::Annotate));
        assert!(JobKind::Fetch.exclusive_with(JobKind::TrashPurge));
        j.start(t(1)).unwrap();
        j.total = Some(1000);
        j.done = 400;
        j.fetch = FetchProgress {
            item_id: "wd-vit-tagger-v3".into(),
            version: "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f".into(),
            path: "/data/models/wd-vit-tagger-v3".into(),
            source: "https://hf-mirror.com".into(),
            downloaded: 300,
            rate: Some(10.0),
            received_at: Some(t(2)),
        };
        j.request_cancel(t(2)).unwrap();
        j.skip_pending(2);
        j.finish(t(3));
        assert_eq!(
            (j.status, j.done, j.skipped, j.failed),
            (JobStatus::Cancelled, 400, 0, 0)
        );
        assert!(j.result().is_none(), "被取消的获取任务没有结果");
        assert!(j.retry().is_err(), "被取消的获取任务不可重试");
        let mut done = Job::new(
            JobId(ulid::Ulid(6)),
            JobParams::Fetch {
                item_id: "wd-vit-tagger-v3".into(),
                source: None,
            },
            Some("wd-vit-tagger-v3".into()),
            t(0),
        );
        done.start(t(1)).unwrap();
        done.fetch = j.fetch.clone();
        done.finish(t(3));
        assert_eq!(done.status, JobStatus::Done);
        assert_eq!(
            serde_json::to_value(done.result().unwrap()).unwrap(),
            serde_json::json!({"kind": "fetch", "item_id": "wd-vit-tagger-v3",
                               "version": "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f",
                               "source": "https://hf-mirror.com", "downloaded": 300,
                               "path": "/data/models/wd-vit-tagger-v3"})
        );
        assert_eq!(ErrorCode::NetworkError.as_str(), "network_error");
        assert_eq!(ErrorCode::ChecksumMismatch.as_str(), "checksum_mismatch");
        assert_eq!(
            serde_json::to_value(ErrorCode::ChecksumMismatch).unwrap(),
            serde_json::json!("checksum_mismatch")
        );
    }

    #[test]
    fn upload_session_idle_timeout() {
        let s = UploadSession {
            id: UploadSessionId(ulid::Ulid(3)),
            job_id: JobId(ulid::Ulid(4)),
            state: UploadState::Open,
            created_at: t(0),
            last_activity_at: t(1000),
        };
        assert!(!s.is_expired(t(1000 + UPLOAD_IDLE_TIMEOUT_MS)));
        assert!(s.is_expired(t(1001 + UPLOAD_IDLE_TIMEOUT_MS)));
        assert!(s.ensure_open(t(2000)).is_ok());
        assert!(s.ensure_open(t(1001 + UPLOAD_IDLE_TIMEOUT_MS)).is_err());
    }

    #[test]
    fn only_remote_provider_errors_name_the_provider() {
        let plain = JobError::new(ErrorCode::NotFound, "gone");
        assert_eq!(
            serde_json::to_value(&plain).unwrap(),
            serde_json::json!({"code": "not_found", "message": "gone"}),
            "其它错误不带 provider"
        );
        let remote = JobError::remote(ErrorCode::ProviderRefused, "llm:local/qwen", "refused");
        assert_eq!(
            serde_json::to_value(&remote).unwrap(),
            serde_json::json!({"code": "provider_refused", "message": "refused", "provider": "llm:local/qwen"})
        );
        // 之前存下的 JSON（没有 provider）照常读取
        let old: JobError =
            serde_json::from_str(r#"{"code": "internal", "message": "x"}"#).unwrap();
        assert_eq!(old.provider, None);
        for code in ErrorCode::REMOTE_PROVIDER_ERRORS {
            assert!(code.is_remote_provider_error());
        }
        assert!(!ErrorCode::ModelUnavailable.is_remote_provider_error());
    }
}
