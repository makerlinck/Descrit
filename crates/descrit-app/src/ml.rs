//! 推理端口：图像解码（descrit-store 实现）、模型注册表与标注会话（descrit-ml 实现）。
//!
//! 标注提供方只返回输出，拿不到任何存储能力：阈值、差异计算与自动填充判断都在 domain / app 中。

use std::fmt;
use std::path::Path;
use std::sync::Arc;

use descrit_domain::{ExecutionProvider, MediaType, ModelProblem, RatingScores};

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

/// 推理运行库的状态（契约 `InferenceRuntime`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RuntimeStatus {
    /// `RuntimeMissing` 或 `RuntimeIncompatible`；None 表示可用
    pub problem: Option<ModelProblem>,
    /// ONNX Runtime 版本，如 1.22.0
    pub version: Option<String>,
    /// 实际加载（或尝试加载）的动态库路径
    pub library_path: Option<String>,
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

/// 最近一次扫描的结果。
#[derive(Clone, Debug, PartialEq)]
pub struct ModelRegistry {
    /// 模型目录的绝对路径
    pub models_dir: String,
    pub runtime: RuntimeStatus,
    /// 按 model_id 升序
    pub models: Vec<ModelInfo>,
}

impl ModelRegistry {
    pub fn get(&self, model_id: &str) -> Option<&ModelInfo> {
        self.models.iter().find(|m| m.model_id == model_id)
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
}
