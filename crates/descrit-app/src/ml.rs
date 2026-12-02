//! 推理端口：图像解码（descrit-store 实现）、模型注册表与标注会话（descrit-ml 实现）。
//!
//! 标注提供方只返回输出，拿不到任何存储能力：阈值、差异计算与自动填充判断都在 domain / app 中。

use std::fmt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::AtomicBool;

use descrit_domain::{ExecutionProvider, JobId, MediaType, ModelProblem, RatingScores};

use crate::MediaError;

/// EXIF 方向校正后的 RGBA8 图像：行优先、没有行填充，`pixels.len() == width * height * 4`。
#[derive(Clone, PartialEq, Eq)]
pub struct RgbaImage {
    pub width: u32,
    pub height: u32,
    pub pixels: Vec<u8>,
}

impl fmt::Debug for RgbaImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "RgbaImage({}x{})", self.width, self.height)
    }
}

/// 解码原图（标注用）。
pub trait ImageDecoder: Send + Sync {
    /// 解码并按 EXIF 方向校正为 RGBA8。与缩略图共用解码的内存上限与并发上限：
    /// 超过像素或内存上限为 `MediaErrorKind::TooLarge`，无法解码为 `Unreadable`。
    fn decode(&self, src: &Path, media: MediaType) -> Result<RgbaImage, MediaError>;

    /// 同 `decode`，另外按长边不超过 `max_edge` 等比缩小（只缩小）。发给远程提供方的图像用它，WD14 的预处理仍用
    /// `decode`（结果与单独运行时一致）。
    fn decode_scaled(
        &self,
        src: &Path,
        media: MediaType,
        max_edge: u32,
    ) -> Result<RgbaImage, MediaError>;
}

/// 标签表中参与提议与参考词库的类别（CSV 类别 0 与 4）；rating 行（9）映射为四项分数，不在这里。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum TagCategory {
    General,
    Character,
}

impl TagCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::General => "general",
            Self::Character => "character",
        }
    }
}

/// 标签表的一行。
#[derive(Clone, Debug, PartialEq)]
pub struct TableTag {
    /// 已按 `descrit_domain::clean_provider_tag` 清理
    pub name: String,
    pub category: TagCategory,
    /// 在模型的 verbatim 名单中（WD14 的颜文字）
    pub verbatim: bool,
    /// 标签表中的使用次数（`count` 列；没有或无法解析时为 None）
    pub count: Option<u64>,
}

/// 模型的标签表：general 与 character 标签，保持文件中的顺序；清理后为空的行已去掉（同名的行保留，
/// 与模型输出一一对应）。扫描到模型时登记为参考词库（`App::register_model_references`）。
#[derive(Clone, Debug, PartialEq)]
pub struct TagTable {
    /// 标签表文件内容的 sha256（小写十六进制），用于判断登记的参考词库是否需要更新
    pub sha256: String,
    /// 模型的 verbatim 名单（manifest 的 `verbatim`，如 `wd14-kaomoji`）；`none` 时为 None
    pub verbatim_list: Option<String>,
    pub tags: Vec<TableTag>,
}

/// 默认阈值（manifest 或 WD14 默认值）。
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Thresholds {
    pub general: f64,
    pub character: f64,
}

/// WD14 的默认阈值：general 0.35、character 0.85（SmilingWolf 推理 Space 的默认值）。
pub const WD14_DEFAULT_THRESHOLDS: Thresholds = Thresholds {
    general: 0.35,
    character: 0.85,
};

/// 模型目录中是否有 manifest.json（契约 `Model.manifest`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ManifestSource {
    File,
    /// 没有 manifest，按 WD14 的默认布局与阈值推断
    Inferred,
}

/// 运行库动态库来自查找顺序中的哪一项（契约 `InferenceRuntime.origin`，docs/05 §6）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum RuntimeOrigin {
    /// 配置 `ml.onnxruntime` / `--onnxruntime`
    Configured,
    /// 环境变量 `ORT_DYLIB_PATH`
    Env,
    /// `<data>/runtime/` 下的平台默认文件名（用户放置）
    DataDir,
    /// 自动获取安装的运行库（托管目录）
    Managed,
    /// 可执行文件所在目录
    ExeDir,
}

impl RuntimeOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Configured => "configured",
            Self::Env => "env",
            Self::DataDir => "data_dir",
            Self::Managed => "managed",
            Self::ExeDir => "exe_dir",
        }
    }
}

/// 推理运行库的状态（契约 `InferenceRuntime`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeStatus {
    /// `RuntimeMissing` 或 `RuntimeIncompatible`；None 表示可用
    pub problem: Option<ModelProblem>,
    /// ONNX Runtime 版本，如 1.22.0
    pub version: Option<String>,
    /// 实际加载（或尝试加载）的动态库路径
    pub library_path: Option<String>,
    /// `library_path` 来自查找顺序中的哪一项；没有找到时为 None
    pub origin: Option<RuntimeOrigin>,
    /// 动态库的 SHA-256 与内置清单一致（只有托管的运行库会被核对，其余恒为 false）
    pub verified: bool,
    /// 配置中启用、且本机可用的执行提供方，按优先顺序；cpu 恒在最后
    pub execution_providers: Vec<ExecutionProvider>,
    /// 新建会话将使用的执行提供方；运行库不可用时为 None
    pub active: Option<ExecutionProvider>,
}

impl RuntimeStatus {
    pub fn available(&self) -> bool {
        self.problem.is_none()
    }
}

/// 注册表中的一个模型（契约 `Model` 中由推理端口提供的部分）。
#[derive(Clone, Debug, PartialEq)]
pub struct ModelInfo {
    pub model_id: String,
    pub name: String,
    /// 模型目录的绝对路径
    pub path: String,
    pub manifest: ManifestSource,
    /// 模型本身的问题（文件、manifest、标签表、校验和、加载）；运行库的问题见 `RuntimeStatus`
    pub problem: Option<ModelProblem>,
    /// model.onnx 的 sha256；首次加载后才有值
    pub sha256: Option<String>,
    /// 正方形输入边长；首次加载后以模型为准
    pub input_size: Option<u32>,
    /// 标签表中 general 与 character 标签数
    pub tag_count: Option<u64>,
    pub thresholds: Thresholds,
    /// 标签表文件的 sha256（扫描时计算）；标签表无法读取时为 None
    pub tags_sha256: Option<String>,
    /// 会话当前是否常驻内存
    pub loaded: bool,
    pub license: Option<String>,
    pub source_url: Option<String>,
}

/// 清单项的类型（契约 `CatalogItem.kind`）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CatalogKind {
    Runtime,
    Model,
}

impl CatalogKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Runtime => "runtime",
            Self::Model => "model",
        }
    }
}

/// 清单项的状态（契约 `CatalogItemState`）。推理端口在扫描时计算前四种；`Fetching`（有排队中或进行中的获取任务）
/// 由 app 按任务叠加。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CatalogState {
    NotInstalled,
    Installed,
    Present,
    Damaged,
    Fetching,
}

impl CatalogState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not_installed",
            Self::Installed => "installed",
            Self::Present => "present",
            Self::Damaged => "damaged",
            Self::Fetching => "fetching",
        }
    }
}

/// 清单项要下载的一个文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogFile {
    /// 文件名（任务项的 key 与 label）
    pub name: String,
    pub size: u64,
}

/// 内置清单中的一项（契约 `CatalogItem` 中由推理端口提供的部分；`job_id` 由 app 叠加）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogEntry {
    pub item_id: String,
    pub kind: CatalogKind,
    pub name: String,
    /// 运行库为版本号；模型为上游仓库固定的 revision
    pub version: String,
    /// 需要下载的总字节数（`files` 之和）
    pub size: u64,
    pub license: Option<String>,
    pub homepage: Option<String>,
    /// 下载来源的根地址，按尝试顺序（服务器配置）
    pub sources: Vec<String>,
    /// 安装位置的绝对路径（运行库为动态库文件，模型为模型目录）
    pub destination: String,
    pub recommended: bool,
    /// 扫描时计算的状态（不会是 `Fetching`）
    pub state: CatalogState,
    pub files: Vec<CatalogFile>,
}

/// 最近一次扫描的结果。
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRegistry {
    /// 模型目录的绝对路径
    pub models_dir: String,
    pub runtime: RuntimeStatus,
    /// 按 model_id 升序
    pub models: Vec<ModelInfo>,
    /// 本平台可以自动获取的项：先是运行库（本平台没有对应的包时没有），再是模型，按清单顺序
    pub catalog: Vec<CatalogEntry>,
}

impl ModelRegistry {
    pub fn get(&self, model_id: &str) -> Option<&ModelInfo> {
        self.models.iter().find(|m| m.model_id == model_id)
    }

    pub fn catalog_entry(&self, item_id: &str) -> Option<&CatalogEntry> {
        self.catalog.iter().find(|c| c.item_id == item_id)
    }

    /// 模型不可用的原因：模型自身的问题优先，其次是运行库的问题。None 表示可用。
    pub fn problem(&self, model: &ModelInfo) -> Option<ModelProblem> {
        model.problem.or(self.runtime.problem)
    }
}

#[derive(Debug, Clone, thiserror::Error)]
pub enum ModelError {
    #[error("model {0} is not registered")]
    NotFound(String),
    #[error("model unavailable ({}): {message}", problem.as_str())]
    Unavailable {
        problem: ModelProblem,
        message: String,
    },
    /// 推理本身失败（例如运行时错误）；模型仍然可用
    #[error("inference failed: {0}")]
    Inference(String),
}

/// 预处理后的模型输入（float32 张量，行优先）。
#[derive(Clone, PartialEq)]
pub struct PreparedInput {
    pub shape: Vec<usize>,
    pub data: Vec<f32>,
}

impl fmt::Debug for PreparedInput {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "PreparedInput({:?})", self.shape)
    }
}

/// 一次推理的输出。`scores` 与 `TaggerSession::tags().tags` 一一对应（模型输出的 sigmoid 概率）；
/// rating 的四项分数只在内存中用于取舍，不保存完整的概率分布。
#[derive(Clone, Debug, PartialEq)]
pub struct TaggerOutput {
    pub scores: Vec<f32>,
    pub rating: RatingScores,
}

/// 加载好的标注会话，可以被多个线程共享（实现按需在内部加锁）。
pub trait TaggerSession: Send + Sync {
    /// 提议的 `provider_version`：`<model_id>@<model.onnx 的 sha256 前 12 位>`
    fn version(&self) -> &str;
    fn execution_provider(&self) -> ExecutionProvider;
    /// 与输出分数对应的标签表
    fn tags(&self) -> &TagTable;
    /// 预处理（只用 CPU，不调用 ONNX Runtime），可以与另一张图的推理并行。
    fn prepare(&self, image: &RgbaImage) -> Result<PreparedInput, ModelError>;
    /// 推理：只在这里调用 ONNX Runtime。
    fn infer(&self, input: &PreparedInput) -> Result<TaggerOutput, ModelError>;
}

/// `Models::session` 的结果。
#[derive(Clone)]
pub struct LoadedSession {
    pub session: Arc<dyn TaggerSession>,
    /// 本次调用加载了会话时的加载耗时（毫秒）；会话已常驻时为 None
    pub load_ms: Option<f64>,
}

/// 一次获取（获取任务的一次执行）。
#[derive(Clone, Debug)]
pub struct FetchRequest<'a> {
    /// 任务 ID：下载的中间文件放在以它命名的 staging 目录中，续跑与重试从那里续传
    pub job_id: JobId,
    pub item_id: &'a str,
    /// 按尝试顺序的来源（都在清单项的 `sources` 中）
    pub sources: &'a [String],
}

/// 获取过程中的回调（在执行获取的线程上调用）。
pub trait FetchObserver {
    /// 进度：`local` 为已在本地的字节数（全部文件之和，含续传前已有的部分），`received` 为自上次回调以来经网络
    /// 收到的字节数。
    fn progress(&mut self, local: u64, received: u64);
    /// 开始（或续传）从 `source` 下载 `file`。
    fn source(&mut self, file: &str, source: &str);
    /// `file` 已下载并通过校验。
    fn file_done(&mut self, file: &str);
}

/// 获取成功。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FetchDone {
    /// 安装位置的绝对路径
    pub path: String,
}

/// 获取失败。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum FetchError {
    /// 清单中没有这一项（或不是本平台的项）
    #[error("catalog item {0} does not exist")]
    UnknownItem(String),
    /// 某个文件在所有来源都失败；`checksum` 为至少一个来源下载到的内容与内置哈希不符（内容已丢弃）
    #[error("{message}")]
    Sources { checksum: bool, message: String },
    /// 执行时安装位置已被占用（不是按清单安装的）
    #[error("{0}")]
    Occupied(String),
    /// 本地读写失败（如磁盘已满）
    #[error("{0}")]
    Io(String),
    /// 被取消标记中止（取消任务或关闭服务）；已下载的部分保留，之后可以续传
    #[error("interrupted")]
    Interrupted,
}

/// 模型注册表与会话。
pub trait Models: Send + Sync {
    /// 最近一次扫描的结果（启动时扫描一次）与当前的会话加载状态；不重新计算文件哈希。
    fn registry(&self) -> ModelRegistry;
    /// 重新扫描模型目录。已加载、且文件大小与修改时间都没有变化的模型保持加载，其余卸载。
    fn rescan(&self) -> ModelRegistry;
    /// 读取模型当前的标签表（登记为参考词库用，不需要运行库）。
    fn tag_table(&self, model_id: &str) -> Result<TagTable, ModelError>;
    /// 按需加载并缓存会话：同一模型只加载一次，跨任务复用。
    fn session(&self, model_id: &str) -> Result<LoadedSession, ModelError>;
    /// 卸载空闲超过配置时间的会话，返回被卸载的 model_id。
    fn unload_idle(&self) -> Vec<String>;

    /// 按内置清单下载、校验并安装一项（docs/05 §6.2）。来源按 `request.sources` 的顺序尝试，某个来源失败（网络或
    /// 校验）就换下一个；`cancel` 被设置后尽快返回 `Interrupted`（不等当前文件下载完）。不重新扫描：成功后由调用方
    /// 重新扫描。默认实现（没有获取能力的端口）总是失败。
    fn fetch(
        &self,
        request: &FetchRequest<'_>,
        observer: &mut dyn FetchObserver,
        cancel: &AtomicBool,
    ) -> Result<FetchDone, FetchError> {
        let _ = (observer, cancel);
        Err(FetchError::UnknownItem(request.item_id.to_string()))
    }

    /// 删除一个获取任务的 staging 目录（任务被取消或移除时）。失败只记日志。
    fn discard_fetch(&self, job_id: JobId) {
        let _ = job_id;
    }

    /// 删除不属于 `keep` 中任务的 staging 目录（启动时），返回删除的目录数。
    fn sweep_fetch_staging(&self, keep: &[JobId]) -> usize {
        let _ = keep;
        0
    }
}
