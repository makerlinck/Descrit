//! 配置（`[ml]` 表）。

use std::path::PathBuf;
use std::time::Duration;

/// 推理适配器的配置。由组合根按配置文件与命令行填好后传入 `OrtModels::open`。
#[derive(Clone, Debug, PartialEq)]
pub struct MlConfig {
    /// 模型目录，默认 `<data>/models`
    pub models_dir: PathBuf,
    /// 数据目录：在 `<data>/runtime/` 下查找 ONNX Runtime 动态库
    pub data_dir: PathBuf,
    /// 配置 `ml.onnxruntime`：动态库的绝对路径（可选，查找顺序的第一位）
    pub onnxruntime: Option<PathBuf>,
    /// 配置 `ml.execution_providers`，默认 `["cpu"]`。没有 `gpu` 特性时只认 `cpu`，其它值记一条警告后忽略
    pub execution_providers: Vec<String>,
    /// 算子内线程数；0 表示由 ONNX Runtime 决定
    pub intra_threads: usize,
    /// 会话空闲多久后卸载（`ml.model_idle_unload_minutes`）
    pub model_idle_unload: Duration,
    /// 自动获取运行库的来源：NuGet v3 flat container 的根地址（https），按顺序尝试（`fetch.nuget_sources`）
    pub nuget_sources: Vec<String>,
    /// 自动获取模型的来源：Hugging Face 端点（https），按顺序尝试（`fetch.huggingface_endpoints` 与 `HF_ENDPOINT`）
    pub huggingface_endpoints: Vec<String>,
}

/// NuGet 官方的 v3 flat container。
pub const DEFAULT_NUGET_SOURCE: &str = "https://api.nuget.org/v3-flatcontainer";
/// Hugging Face 官方端点。
pub const DEFAULT_HUGGINGFACE_ENDPOINT: &str = "https://huggingface.co";

impl MlConfig {
    /// 会话默认的空闲卸载时间：10 分钟。
    pub const DEFAULT_IDLE_UNLOAD: Duration = Duration::from_secs(10 * 60);

    /// 默认配置：`<data>/models`、不指定动态库、只用 CPU、线程数由 ONNX Runtime 决定、空闲 10 分钟后卸载，
    /// 自动获取只用官方来源。
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            models_dir: data_dir.join("models"),
            data_dir,
            onnxruntime: None,
            execution_providers: vec!["cpu".into()],
            intra_threads: 0,
            model_idle_unload: Self::DEFAULT_IDLE_UNLOAD,
            nuget_sources: vec![DEFAULT_NUGET_SOURCE.into()],
            huggingface_endpoints: vec![DEFAULT_HUGGINGFACE_ENDPOINT.into()],
        }
    }
}
