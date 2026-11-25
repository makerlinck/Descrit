//! ONNX Runtime 动态库：查找、加载（进程级，只有一个）与执行提供方。
//!
//! ort 的 `load-dynamic` 把动态库保存在进程级的 `OnceLock` 中，环境（`Environment`）每个进程也只能创建一个；
//! 在 `init_from` 成功之前调用任何 ort API，ort 都会去 `ORT_DYLIB_PATH` 或系统搜索路径加载并在失败时 panic。
//! 所以这里：
//!
//! - 只在 `init_from` 与环境创建都成功之后才调用其它 ort API；
//! - 第一次成功的加载生效，之后（例如测试中打开的另一个注册表）配置了别的路径时，沿用已加载的运行库并记一条警告；
//! - 加载失败（文件无法加载、版本过低）不改变进程状态，之后可以用别的路径再试；
//! - `init_from` 成功但环境创建失败时，动态库已被 ort 固定，之后的尝试只能沿用这个库。

use std::ffi::OsStr;
use std::fs;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use descrit_app::RuntimeStatus;
use descrit_domain::{ExecutionProvider, ModelProblem};
use ort::environment::Environment;

use crate::files::canonicalize;

/// 平台默认的动态库文件名（在 `<data>/runtime/` 与可执行文件所在目录下查找）。
#[cfg(windows)]
pub const RUNTIME_LIBRARY_NAME: &str = "onnxruntime.dll";
/// 平台默认的动态库文件名（在 `<data>/runtime/` 与可执行文件所在目录下查找）。
#[cfg(target_os = "macos")]
pub const RUNTIME_LIBRARY_NAME: &str = "libonnxruntime.dylib";
/// 平台默认的动态库文件名（在 `<data>/runtime/` 与可执行文件所在目录下查找）。
#[cfg(not(any(windows, target_os = "macos")))]
pub const RUNTIME_LIBRARY_NAME: &str = "libonnxruntime.so";

/// 所需的最低 ONNX Runtime 版本（由 ort 的 API 级别决定），如 `1.17`。
pub fn min_onnxruntime_version() -> String {
    format!("1.{}", ort::MINOR_VERSION)
}

/// 查找 ONNX Runtime 动态库（纯函数，便于测试）。依次为：
///
/// 1. 配置 `ml.onnxruntime`；
/// 2. 环境变量 `ORT_DYLIB_PATH`；
/// 3. `<data>/runtime/` 下的平台默认文件名；
/// 4. 可执行文件所在目录下的同名文件。
///
/// 第一个存在的普通文件（可以经过符号链接）生效，返回规范化后的绝对路径。只认绝对路径：相对路径记一条警告后
/// 跳过；**从不使用系统搜索路径**（Windows 的 System32 自带一个旧版 `onnxruntime.dll`）。
pub fn find_runtime_library(
    configured: Option<&Path>,
    env_ort_dylib_path: Option<&OsStr>,
    data_dir: &Path,
    exe_dir: Option<&Path>,
) -> Option<PathBuf> {
    let candidates = [
        ("ml.onnxruntime", configured.map(Path::to_path_buf), true),
        (
            "ORT_DYLIB_PATH",
            env_ort_dylib_path
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            true,
        ),
        (
            "data directory",
            Some(data_dir.join("runtime").join(RUNTIME_LIBRARY_NAME)),
            false,
        ),
        (
            "executable directory",
            exe_dir.map(|d| d.join(RUNTIME_LIBRARY_NAME)),
            false,
        ),
    ];
    for (source, path, explicit) in candidates {
        let Some(path) = path else { continue };
        if !path.is_absolute() {
            tracing::warn!(
                source,
                path = %path.display(),
                "ignoring a relative ONNX Runtime library path: only absolute paths are loaded"
            );
            continue;
        }
        match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => match canonicalize(&path) {
                Ok(real) => {
                    tracing::debug!(source, path = %real.display(), "found ONNX Runtime library");
                    return Some(real);
                }
                Err(e) => {
                    tracing::warn!(source, path = %path.display(), error = %e, "cannot resolve the ONNX Runtime library path");
                }
            },
            Ok(_) => {
                tracing::warn!(source, path = %path.display(), "ONNX Runtime library path is not a regular file");
            }
            Err(e) if explicit => {
                tracing::warn!(source, path = %path.display(), error = %e, "configured ONNX Runtime library not found");
            }
            Err(_) => {}
        }
    }
    None
}

/// 已加载的运行库（进程内唯一）。
pub(crate) struct Runtime {
    pub env: Environment,
    pub library_path: PathBuf,
    pub version: Option<String>,
    /// 本运行库可用的 GPU 执行提供方（只含编译进来的类型；没有 `gpu` 特性时为空）
    gpu_available: Vec<ExecutionProvider>,
}

impl Runtime {
    /// 新建会话依次注册的执行提供方：配置中、且本运行库可用的 GPU 执行提供方，按配置顺序；cpu 恒在最后。
    pub fn session_eps(&self, configured_gpu: &[ExecutionProvider]) -> Vec<ExecutionProvider> {
        configured_gpu
            .iter()
            .copied()
            .filter(|ep| self.gpu_available.contains(ep))
            .chain([ExecutionProvider::Cpu])
            .collect()
    }
}

/// 一个注册表看到的运行库状态。
#[derive(Clone)]
pub(crate) enum RuntimeState {
    Missing,
    Incompatible {
        library_path: PathBuf,
        version: Option<String>,
        message: String,
    },
    Ready(Arc<Runtime>),
}

impl RuntimeState {
    pub fn problem(&self) -> Option<(ModelProblem, String)> {
        match self {
            Self::Missing => Some((
                ModelProblem::RuntimeMissing,
                format!("ONNX Runtime library ({RUNTIME_LIBRARY_NAME}) not found"),
            )),
            Self::Incompatible { message, .. } => {
                Some((ModelProblem::RuntimeIncompatible, message.clone()))
            }
            Self::Ready(_) => None,
        }
    }

    pub fn status(&self, configured_gpu: &[ExecutionProvider]) -> RuntimeStatus {
        match self {
            Self::Missing => RuntimeStatus {
                problem: Some(ModelProblem::RuntimeMissing),
                version: None,
                library_path: None,
                execution_providers: Vec::new(),
                active: None,
            },
            Self::Incompatible {
                library_path,
                version,
                ..
            } => RuntimeStatus {
                problem: Some(ModelProblem::RuntimeIncompatible),
                version: version.clone(),
                library_path: Some(library_path.to_string_lossy().into_owned()),
                execution_providers: Vec::new(),
                active: None,
            },
            Self::Ready(rt) => {
                let eps = rt.session_eps(configured_gpu);
                RuntimeStatus {
                    problem: None,
                    version: rt.version.clone(),
                    library_path: Some(rt.library_path.to_string_lossy().into_owned()),
                    active: eps.first().copied(),
                    execution_providers: eps,
                }
            }
        }
    }
}

enum Global {
    Empty,
    /// `init_from` 成功（动态库已固定在 ort 中，之后的 `init_from` 不再记录版本号），但环境创建失败
    LibraryOnly(PathBuf, Option<String>),
    Ready(Arc<Runtime>),
}

static GLOBAL: Mutex<Global> = Mutex::new(Global::Empty);

/// 查找并加载运行库（找不到为 `Missing`）。
pub(crate) fn locate_and_load(
    configured: Option<&Path>,
    env_ort_dylib_path: Option<&OsStr>,
    data_dir: &Path,
    exe_dir: Option<&Path>,
) -> RuntimeState {
    match find_runtime_library(configured, env_ort_dylib_path, data_dir, exe_dir) {
        Some(path) => load(&path),
        None => {
            tracing::warn!(
                "ONNX Runtime library not found (ml.onnxruntime, ORT_DYLIB_PATH, {}, executable directory); WD14 is unavailable",
                data_dir
                    .join("runtime")
                    .join(RUNTIME_LIBRARY_NAME)
                    .display()
            );
            RuntimeState::Missing
        }
    }
}

/// 加载 `path`（绝对路径）上的运行库。所有错误都转成状态，不会 panic。
pub(crate) fn load(path: &Path) -> RuntimeState {
    let mut global = GLOBAL.lock().unwrap_or_else(PoisonError::into_inner);
    let (pinned, known_version) = match &*global {
        Global::Ready(rt) => {
            if rt.library_path != path {
                tracing::warn!(
                    loaded = %rt.library_path.display(),
                    requested = %path.display(),
                    "ONNX Runtime is already loaded in this process; keeping the loaded library"
                );
            }
            return RuntimeState::Ready(rt.clone());
        }
        Global::LibraryOnly(loaded, version) => {
            if loaded != path {
                tracing::warn!(
                    loaded = %loaded.display(),
                    requested = %path.display(),
                    "ONNX Runtime library is already loaded in this process; retrying with it"
                );
            }
            (loaded.clone(), version.clone())
        }
        Global::Empty => (path.to_path_buf(), None),
    };
    let incompatible = |version: Option<String>, message: String| {
        tracing::warn!(path = %pinned.display(), %message, "cannot use ONNX Runtime; WD14 is unavailable");
        RuntimeState::Incompatible {
            library_path: pinned.clone(),
            version,
            message,
        }
    };

    let (result, logged_version) = init_from(&pinned);
    let builder = match result {
        Ok(Ok(builder)) => builder,
        Ok(Err(e)) => {
            let version = match &e {
                ort::LoadDynamicError::BadVersion { version_str, .. } => Some(version_str.clone()),
                _ => None,
            };
            let message = match &e {
                ort::LoadDynamicError::BadVersion { version_str, .. } => format!(
                    "ONNX Runtime {version_str} is too old; {} or newer is required",
                    min_onnxruntime_version()
                ),
                other => other.to_string(),
            };
            return incompatible(version, message);
        }
        Err(_) => return incompatible(None, "loading the library panicked".into()),
    };
    // 动态库此时已固定在 ort 的进程级状态中
    let version = logged_version.or(known_version).or_else(build_version);
    *global = Global::LibraryOnly(pinned.clone(), version.clone());
    let env = match panic::catch_unwind(AssertUnwindSafe(|| {
        builder.with_name("descrit").with_telemetry(false).build()
    })) {
        Ok(Ok(env)) => env,
        Ok(Err(e)) => {
            return incompatible(version, format!("cannot create the environment: {e}"));
        }
        Err(_) => return incompatible(version, "creating the environment panicked".into()),
    };
    // ort 把 ONNX Runtime 的日志转给 tracing；只要警告及以上
    env.set_log_level(ort::logging::LogLevel::Warning);
    let runtime = Arc::new(Runtime {
        env,
        library_path: pinned.clone(),
        gpu_available: gpu_available(),
        version,
    });
    tracing::info!(
        path = %pinned.display(),
        version = runtime.version.as_deref().unwrap_or("unknown"),
        gpu = ?runtime.gpu_available,
        "loaded ONNX Runtime"
    );
    *global = Global::Ready(runtime.clone());
    RuntimeState::Ready(runtime)
}

/// 调用 `ort::init_from`，同时取出运行库的版本号。
///
/// ort 的安全 API 不提供版本号：`ort::info()` 的构建信息里只有 git 分支，微软官方的 NuGet 构建中是 `HEAD`。
/// ort 在 `init_from` 中会用 tracing 记一条 `Loaded ONNX Runtime dylib from "…"; version '1.22.0'`，这里在
/// 调用期间换上一个只收集这条日志的订阅者（只影响当前线程的这一次调用）。ort 固定为精确版本，日志格式不会意外
/// 改变；真实运行库的测试断言了版本号。取不到时退回到构建信息中的 `rel-x.y.z` 分支名，再取不到为 None。
fn init_from(
    path: &Path,
) -> (
    std::thread::Result<Result<ort::environment::EnvironmentBuilder, ort::LoadDynamicError>>,
    Option<String>,
) {
    let found = Arc::new(Mutex::new(None));
    let dispatch = tracing::Dispatch::new(VersionCapture(found.clone()));
    let result = tracing::dispatcher::with_default(&dispatch, || {
        panic::catch_unwind(|| ort::init_from(path))
    });
    let version = lock_ignoring_poison(&found).take();
    (result, version)
}

fn lock_ignoring_poison<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

/// 只收集 ort 日志中的版本号的订阅者。
struct VersionCapture(Arc<Mutex<Option<String>>>);

impl tracing::Subscriber for VersionCapture {
    fn enabled(&self, metadata: &tracing::Metadata<'_>) -> bool {
        metadata.is_event() && metadata.target().starts_with("ort")
    }

    fn new_span(&self, _: &tracing::span::Attributes<'_>) -> tracing::span::Id {
        tracing::span::Id::from_u64(1)
    }

    fn record(&self, _: &tracing::span::Id, _: &tracing::span::Record<'_>) {}

    fn record_follows_from(&self, _: &tracing::span::Id, _: &tracing::span::Id) {}

    fn event(&self, event: &tracing::Event<'_>) {
        struct Message(Option<String>);
        impl tracing::field::Visit for Message {
            fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
                if field.name() == "message" {
                    self.0 = Some(format!("{value:?}"));
                }
            }
        }
        let mut message = Message(None);
        event.record(&mut message);
        if let Some(v) = message.0.as_deref().and_then(parse_logged_version) {
            *lock_ignoring_poison(&self.0) = Some(v);
        }
    }

    fn enter(&self, _: &tracing::span::Id) {}

    fn exit(&self, _: &tracing::span::Id) {}
}

/// ort 日志 `… version '1.22.0'` 中的版本号。
fn parse_logged_version(message: &str) -> Option<String> {
    let v = message.rsplit_once("version '")?.1.strip_suffix('\'')?;
    valid_version(v).then(|| v.to_string())
}

/// 构建信息（`ORT Build Info: git-branch=rel-1.22.0, …`）中的版本号。
fn build_version() -> Option<String> {
    let info = panic::catch_unwind(ort::info).ok()?;
    parse_build_version(info)
}

fn parse_build_version(info: &str) -> Option<String> {
    let branch = info.split("git-branch=").nth(1)?.split([',', ' ']).next()?;
    let version = branch.strip_prefix("rel-")?;
    valid_version(version).then(|| version.to_string())
}

fn valid_version(v: &str) -> bool {
    v.split('.').count() >= 2
        && v.split('.')
            .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
}

/// 配置中的执行提供方 → 要尝试的 GPU 执行提供方（按配置顺序、去重；cpu 不在其中，总是最后兜底）。
pub(crate) fn configured_gpu_eps(values: &[String]) -> Vec<ExecutionProvider> {
    let mut out = Vec::new();
    for value in values {
        match ExecutionProvider::parse(value.trim()) {
            Some(ExecutionProvider::Cpu) => {}
            Some(ep) if cfg!(feature = "gpu") => {
                if !out.contains(&ep) {
                    out.push(ep);
                }
            }
            Some(ep) => tracing::warn!(
                execution_provider = ep.as_str(),
                "this build has no GPU execution providers (feature `gpu`); ignored"
            ),
            None => {
                tracing::warn!(execution_provider = %value, "unknown execution provider; ignored")
            }
        }
    }
    out
}

/// 本运行库可用的 GPU 执行提供方（ORT 的 `GetAvailableProviders`）。
#[cfg(feature = "gpu")]
fn gpu_available() -> Vec<ExecutionProvider> {
    use ort::ep::ExecutionProvider as _;
    let mut out = Vec::new();
    for (ep, available) in [
        (ExecutionProvider::Cuda, ort::ep::CUDA::is_available()),
        (
            ExecutionProvider::DirectMl,
            ort::ep::DirectML::is_available(),
        ),
        (ExecutionProvider::CoreMl, ort::ep::CoreML::is_available()),
    ] {
        match available {
            Ok(true) => out.push(ep),
            Ok(false) => {}
            Err(e) => {
                tracing::warn!(execution_provider = ep.as_str(), error = %e, "cannot query execution provider")
            }
        }
    }
    out
}

#[cfg(not(feature = "gpu"))]
fn gpu_available() -> Vec<ExecutionProvider> {
    Vec::new()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_version_parsing() {
        assert_eq!(
            parse_build_version(
                "ORT Build Info: git-branch=rel-1.17.3, git-commit-id=56b660f, build type=Release"
            )
            .as_deref(),
            Some("1.17.3")
        );
        assert_eq!(
            parse_build_version("ORT Build Info: git-branch=main, x"),
            None
        );
        assert_eq!(
            parse_build_version("ORT Build Info: git-branch=rel-1.x, x"),
            None
        );
        assert_eq!(parse_build_version("nothing"), None);
        assert_eq!(
            parse_logged_version(
                "Loaded ONNX Runtime dylib from \"/opt/libonnxruntime.so\"; version '1.32.0'"
            )
            .as_deref(),
            Some("1.32.0")
        );
        assert_eq!(parse_logged_version("version 'x.y'"), None);
        assert_eq!(parse_logged_version("Successfully registered `CPU`"), None);
    }

    #[test]
    fn configured_execution_providers() {
        let values: Vec<String> = ["cuda", "cpu", "bogus", "directml", "cuda"]
            .map(String::from)
            .to_vec();
        let eps = configured_gpu_eps(&values);
        if cfg!(feature = "gpu") {
            assert_eq!(
                eps,
                vec![ExecutionProvider::Cuda, ExecutionProvider::DirectMl]
            );
        } else {
            assert!(eps.is_empty(), "没有 gpu 特性时只认 cpu");
        }
    }

    /// 查找顺序：配置 → ORT_DYLIB_PATH → <data>/runtime → 可执行文件目录；相对路径与不存在的文件跳过。
    #[test]
    fn lookup_order() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        let data = root.join("data");
        let exe = root.join("bin");
        fs::create_dir_all(data.join("runtime")).unwrap();
        fs::create_dir_all(&exe).unwrap();
        let configured = root.join("configured").join("libonnxruntime.so.1.22.0");
        let env = root.join("env").join("custom-ort.bin");
        let in_data = data.join("runtime").join(RUNTIME_LIBRARY_NAME);
        let in_exe = exe.join(RUNTIME_LIBRARY_NAME);
        let find =
            |c: Option<&Path>, e: Option<&OsStr>| find_runtime_library(c, e, &data, Some(&exe));

        // 什么都没有：None（不会退回到按名称在系统搜索路径中加载）
        assert_eq!(find(None, None), None);
        assert_eq!(find(Some(&configured), Some(env.as_os_str())), None);

        for f in [&configured, &env, &in_data, &in_exe] {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, b"not really a library").unwrap();
        }
        assert_eq!(
            find(Some(&configured), Some(env.as_os_str())),
            Some(configured.clone())
        );
        assert_eq!(find(None, Some(env.as_os_str())), Some(env.clone()));
        assert_eq!(
            find(None, Some(OsStr::new(""))),
            Some(in_data.clone()),
            "空的环境变量视为未设置"
        );
        assert_eq!(find(None, None), Some(in_data.clone()));
        fs::remove_file(&in_data).unwrap();
        assert_eq!(find(None, None), Some(in_exe.clone()));
        assert_eq!(find_runtime_library(None, None, &data, None), None);

        // 相对路径被忽略，即使当前目录下恰好有这个文件
        assert_eq!(
            find(
                Some(Path::new(RUNTIME_LIBRARY_NAME)),
                Some(OsStr::new(RUNTIME_LIBRARY_NAME))
            ),
            Some(in_exe.clone())
        );
        // 不存在的配置路径与目录都跳过
        assert_eq!(
            find(Some(&root.join("missing.so")), Some(root.as_os_str())),
            Some(in_exe.clone())
        );
    }

    /// 符号链接（如 libonnxruntime.so → libonnxruntime.so.1.22.0）解析为真实文件。
    #[test]
    fn lookup_resolves_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        let real = root.join("libonnxruntime.so.1.22.0");
        fs::write(&real, b"x").unwrap();
        fs::create_dir(root.join("runtime")).unwrap();
        let link = root.join("runtime").join(RUNTIME_LIBRARY_NAME);
        if !crate::test_util::try_symlink(&real, &link) {
            return;
        }
        assert_eq!(find_runtime_library(None, None, &root, None), Some(real));
    }

    /// 加载失败（这里是一个不是动态库的文件）转成 runtime_incompatible，不 panic，也不影响之后的尝试。
    #[test]
    fn unloadable_library_is_incompatible() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        let fake = root.join(RUNTIME_LIBRARY_NAME);
        fs::write(&fake, b"definitely not a shared library").unwrap();
        for _ in 0..2 {
            let state = load(&fake);
            let status = state.status(&[]);
            assert_eq!(status.problem, Some(ModelProblem::RuntimeIncompatible));
            assert_eq!(
                status.library_path.as_deref(),
                Some(fake.to_string_lossy().as_ref())
            );
            assert_eq!(status.active, None);
            assert!(status.execution_providers.is_empty());
        }
        assert!(matches!(&*GLOBAL.lock().unwrap(), Global::Empty));
        assert_eq!(
            RuntimeState::Missing.status(&[]).problem,
            Some(ModelProblem::RuntimeMissing)
        );
    }
}
