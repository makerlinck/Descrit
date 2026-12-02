//! 推理适配器：实现 app 层的模型端口（`descrit_app::Models`、`TaggerSession`）。
//!
//! - 模型目录注册表：`<models_dir>/<model_id>/`，可选的 `manifest.json`（`descrit.model.v1`），
//!   没有 manifest 时按 WD14 的默认布局推断；
//! - WD14 标签表（`selected_tags.csv`）的解析与名称清理；
//! - ONNX Runtime 经 ort 的 `load-dynamic` 在运行时按绝对路径加载（构建期不下载、不链接原生库），
//!   找不到或无法加载时服务照常运行，只是推理不可用；
//! - WD14 预处理与 SmilingWolf 的 Python 参考实现逐值一致；
//! - 自动获取（docs/05 §6.2）：内置清单（`catalog`）中的运行库与模型经 descrit-net 下载，只认内置的哈希，
//!   安装到托管目录或模型目录。
//!
//! ort 固定为 `=2.0.0-rc.15`，不启用任何 `api-NN` 特性（ONNX Runtime C API 17），所以运行库最低为 1.17
//! （`min_onnxruntime_version()`；在 1.17.3 与 1.32.0 上验证）。非默认特性 `gpu` 打开 ort 的 CUDA、DirectML 与
//! CoreML 执行提供方，在 load-dynamic 下都不需要构建期的原生库，Linux 与 Windows MSVC 上都能编译。
//!
//! 只有组合根 descrit-runtime 依赖本 crate。

mod catalog;
mod config;
mod fetch;
#[cfg(test)]
mod fetch_tests;
mod files;
mod manifest;
mod models;
mod preprocess;
mod registry;
mod runtime;
mod session;
mod tags;
#[cfg(test)]
mod test_util;
#[cfg(test)]
mod tests;

pub use config::{DEFAULT_HUGGINGFACE_ENDPOINT, DEFAULT_NUGET_SOURCE, MlConfig};
pub use models::OrtModels;
pub use preprocess::preprocess;
pub use runtime::{
    FoundRuntime, ManagedRuntime, RUNTIME_LIBRARY_NAME, find_runtime_library,
    min_onnxruntime_version,
};
