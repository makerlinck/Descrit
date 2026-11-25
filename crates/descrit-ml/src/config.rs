//! 配置（`[ml]` 表，plan §3.2）。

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
}

impl MlConfig {
    /// 会话默认的空闲卸载时间：10 分钟。
    pub const DEFAULT_IDLE_UNLOAD: Duration = Duration::from_secs(10 * 60);

    /// 默认配置：`<data>/models`、不指定动态库、只用 CPU、线程数由 ONNX Runtime 决定、空闲 10 分钟后卸载。
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            models_dir: data_dir.join("models"),
            data_dir,
            onnxruntime: None,
            execution_providers: vec!["cpu".into()],
            intra_threads: 0,
            model_idle_unload: Self::DEFAULT_IDLE_UNLOAD,
        }
    }
}
