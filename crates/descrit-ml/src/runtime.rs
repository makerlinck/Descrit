//! ONNX Runtime 动态库：查找、加载（进程级，只有一个）与执行提供方。
//!
//! ort 的 `load-dynamic` 把动态库保存在进程级的 `OnceLock` 中，环境（`Environment`）每个进程也只能创建一个；
//! 在 `init_from` 成功之前调用任何 ort API，ort 都会去 `ORT_DYLIB_PATH` 或系统搜索路径加载并在失败时 panic。
//! 所以这里：
//!
//! - 只在 `init_from` 与环境创建都成功之后才调用其它 ort API；
//! - 第一次成功的加载生效，之后（例如测试中打开的另一个注册表）配置了别的路径时，沿用已加载的运行库并记一条警告；
//! - 加载失败（文件无法加载、版本过低）不改变进程状态，之后可以用别的路径再试：隐式来源（data_dir、托管、
//!   程序目录）这样失败时继续试查找顺序中的下一个；显式来源（配置、`ORT_DYLIB_PATH`）失败时报告，不回退；
//! - `init_from` 成功但环境创建失败时，动态库已被 ort 固定，之后的尝试只能沿用这个库。
//!
//! 所以自动获取安装的（托管的）运行库只在运行库仍不可用时立即生效；已加载的运行库在进程内不会更换（Windows 上
//! 已加载的动态库也被锁定，不能替换或删除）。

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use descrit_app::{RuntimeOrigin, RuntimeStatus};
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

/// 托管的运行库（自动获取安装的）：路径与内置清单中的 SHA-256（小写十六进制）。
#[derive(Clone, Copy, Debug)]
pub struct ManagedRuntime<'a> {
    pub path: &'a Path,
    pub sha256: &'a str,
}

/// 找到的运行库：规范化后的绝对路径、来源，以及是否通过了清单的 SHA-256 核对（只有托管的会被核对）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FoundRuntime {
    pub path: PathBuf,
    pub origin: RuntimeOrigin,
    pub verified: bool,
}

/// 查找 ONNX Runtime 动态库（纯函数，文件哈希由调用方注入，便于测试）。依次为：
///
/// 1. 配置 `ml.onnxruntime`；
/// 2. 环境变量 `ORT_DYLIB_PATH`；
/// 3. `<data>/runtime/` 下的平台默认文件名（用户放置）；
/// 4. 托管的运行库（`<data>/runtime/managed/<版本目录>/`）：**加载前**计算 SHA-256，与清单不符（或无法读取）时
///    记一条警告、跳过，继续往下；
/// 5. 可执行文件所在目录下的同名文件。
///
/// 第一个存在的普通文件（可以经过符号链接）生效，返回规范化后的绝对路径。只认绝对路径：相对路径记一条警告后
/// 跳过；**从不使用系统搜索路径**（Windows 的 System32 自带一个旧版 `onnxruntime.dll`）。托管的运行库与清单
/// 状态用同一个判断（`fetch::check_managed_library`，跟随符号链接）。
pub fn find_runtime_library(
    configured: Option<&Path>,
    env_ort_dylib_path: Option<&OsStr>,
    data_dir: &Path,
    managed: Option<ManagedRuntime<'_>>,
    exe_dir: Option<&Path>,
    sha256: &dyn Fn(&Path) -> io::Result<String>,
) -> Option<FoundRuntime> {
    find_runtime_library_after(
        &Lookup {
            configured,
            env_ort_dylib_path,
            data_dir,
            managed,
            exe_dir,
        },
        &[],
        sha256,
    )
}

/// 显式指定的来源（配置、`ORT_DYLIB_PATH`）：加载失败时报告，不回退到之后的来源。
fn is_explicit(origin: RuntimeOrigin) -> bool {
    matches!(origin, RuntimeOrigin::Configured | RuntimeOrigin::Env)
}

/// 同 [`find_runtime_library`]，但跳过 `tried` 中的来源（它们已经加载失败）。
fn find_runtime_library_after(
    lookup: &Lookup<'_>,
    tried: &[RuntimeOrigin],
    sha256: &dyn Fn(&Path) -> io::Result<String>,
) -> Option<FoundRuntime> {
    let Lookup {
        configured,
        env_ort_dylib_path,
        data_dir,
        managed,
        exe_dir,
    } = *lookup;
    let candidates = [
        (
            RuntimeOrigin::Configured,
            configured.map(Path::to_path_buf),
            true,
        ),
        (
            RuntimeOrigin::Env,
            env_ort_dylib_path
                .filter(|s| !s.is_empty())
                .map(PathBuf::from),
            true,
        ),
        (
            RuntimeOrigin::DataDir,
            Some(data_dir.join("runtime").join(RUNTIME_LIBRARY_NAME)),
            false,
        ),
        (
            RuntimeOrigin::Managed,
            managed.map(|m| m.path.to_path_buf()),
            false,
        ),
        (
            RuntimeOrigin::ExeDir,
            exe_dir.map(|d| d.join(RUNTIME_LIBRARY_NAME)),
            false,
        ),
    ];
    for (origin, path, explicit) in candidates {
        if tried.contains(&origin) {
            continue;
        }
        let Some(path) = path else { continue };
        let source = origin.as_str();
        if !path.is_absolute() {
            tracing::warn!(
                source,
                path = %path.display(),
                "ignoring a relative ONNX Runtime library path: only absolute paths are loaded"
            );
            continue;
        }
        let real = match fs::metadata(&path) {
            Ok(meta) if meta.is_file() => match canonicalize(&path) {
                Ok(real) => real,
                Err(e) => {
                    tracing::warn!(source, path = %path.display(), error = %e, "cannot resolve the ONNX Runtime library path");
                    continue;
                }
            },
            Ok(_) => {
                tracing::warn!(source, path = %path.display(), "ONNX Runtime library path is not a regular file");
                continue;
            }
            Err(e) if explicit => {
                tracing::warn!(source, path = %path.display(), error = %e, "configured ONNX Runtime library not found");
                continue;
            }
            Err(_) => continue,
        };
        let mut verified = false;
        if let (RuntimeOrigin::Managed, Some(m)) = (origin, managed) {
            match crate::fetch::check_managed_library(&path, m.sha256, sha256) {
                crate::fetch::ManagedCheck::Matches => verified = true,
                crate::fetch::ManagedCheck::Mismatch(actual) => {
                    tracing::warn!(
                        path = %real.display(),
                        expected = m.sha256,
                        actual,
                        "managed ONNX Runtime library does not match the catalog; not loading it"
                    );
                    continue;
                }
                other => {
                    tracing::warn!(path = %real.display(), check = ?other, "cannot verify the managed ONNX Runtime library; not loading it");
                    continue;
                }
            }
        }
        tracing::debug!(source, path = %real.display(), "found ONNX Runtime library");
        return Some(FoundRuntime {
            path: real,
            origin,
            verified,
        });
    }
    None
}

/// 已加载的运行库（进程内唯一）。
pub(crate) struct Runtime {
    pub env: Environment,
    pub library_path: PathBuf,
    pub origin: RuntimeOrigin,
    pub verified: bool,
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
        origin: RuntimeOrigin,
        verified: bool,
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
                origin: None,
                verified: false,
                execution_providers: Vec::new(),
                active: None,
            },
            Self::Incompatible {
                library_path,
                origin,
                verified,
                version,
                ..
            } => RuntimeStatus {
                problem: Some(ModelProblem::RuntimeIncompatible),
                version: version.clone(),
                library_path: Some(library_path.to_string_lossy().into_owned()),
                origin: Some(*origin),
                verified: *verified,
                execution_providers: Vec::new(),
                active: None,
            },
            Self::Ready(rt) => {
                let eps = rt.session_eps(configured_gpu);
                RuntimeStatus {
                    problem: None,
                    version: rt.version.clone(),
                    library_path: Some(rt.library_path.to_string_lossy().into_owned()),
                    origin: Some(rt.origin),
                    verified: rt.verified,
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
    LibraryOnly(FoundRuntime, Option<String>),
    Ready(Arc<Runtime>),
}

static GLOBAL: Mutex<Global> = Mutex::new(Global::Empty);

/// 查找运行库的输入（配置、环境与托管的运行库）。
#[derive(Clone, Copy)]
pub(crate) struct Lookup<'a> {
    pub configured: Option<&'a Path>,
    pub env_ort_dylib_path: Option<&'a OsStr>,
    pub data_dir: &'a Path,
    pub managed: Option<ManagedRuntime<'a>>,
    pub exe_dir: Option<&'a Path>,
}

/// 查找并加载运行库（找不到为 `Missing`）。托管的运行库在加载前核对 SHA-256。
pub(crate) fn locate_and_load(lookup: &Lookup<'_>) -> RuntimeState {
    locate_with(
        lookup,
        &crate::fetch::file_sha256,
        &mut load,
        &process_pinned,
    )
}

/// 进程中是否已经固定了一个运行库（之后的加载只能沿用它）。
fn process_pinned() -> bool {
    !matches!(
        &*GLOBAL.lock().unwrap_or_else(PoisonError::into_inner),
        Global::Empty
    )
}

/// 按查找顺序加载：隐式来源（data_dir、托管、程序目录）加载失败、且失败没有固定进程状态（例如版本过低、
/// 不是动态库）时继续试下一个来源；显式来源失败，或进程状态已经固定时，报告这次的结果。都失败时报告第一个失败。
/// `load` 与 `pinned` 可以注入（测试）。
fn locate_with(
    lookup: &Lookup<'_>,
    sha256: &dyn Fn(&Path) -> io::Result<String>,
    load: &mut dyn FnMut(&FoundRuntime) -> RuntimeState,
    pinned: &dyn Fn() -> bool,
) -> RuntimeState {
    let mut tried = Vec::new();
    let mut first_failure = None;
    while let Some(found) = find_runtime_library_after(lookup, &tried, sha256) {
        let state = load(&found);
        if !matches!(state, RuntimeState::Incompatible { .. })
            || is_explicit(found.origin)
            || pinned()
        {
            return state;
        }
        tracing::warn!(
            path = %found.path.display(),
            origin = found.origin.as_str(),
            "cannot use this ONNX Runtime library; trying the next one"
        );
        tried.push(found.origin);
        first_failure.get_or_insert(state);
    }
    if let Some(state) = first_failure {
        return state;
    }
    tracing::warn!(
        "ONNX Runtime library not found (ml.onnxruntime, ORT_DYLIB_PATH, {}, managed, executable directory); WD14 is unavailable",
        lookup
            .data_dir
            .join("runtime")
            .join(RUNTIME_LIBRARY_NAME)
            .display()
    );
    RuntimeState::Missing
}

/// 加载找到的运行库（绝对路径）。所有错误都转成状态，不会 panic。
pub(crate) fn load(found: &FoundRuntime) -> RuntimeState {
    let mut global = GLOBAL.lock().unwrap_or_else(PoisonError::into_inner);
    let (pinned, known_version) = match &*global {
        Global::Ready(rt) => {
            if rt.library_path != found.path {
                tracing::warn!(
                    loaded = %rt.library_path.display(),
                    requested = %found.path.display(),
                    "ONNX Runtime is already loaded in this process; keeping the loaded library"
                );
            }
            return RuntimeState::Ready(rt.clone());
        }
        Global::LibraryOnly(loaded, version) => {
            if loaded.path != found.path {
                tracing::warn!(
                    loaded = %loaded.path.display(),
                    requested = %found.path.display(),
                    "ONNX Runtime library is already loaded in this process; retrying with it"
                );
            }
            (loaded.clone(), version.clone())
        }
        Global::Empty => (found.clone(), None),
    };
    let incompatible = |version: Option<String>, message: String| {
        tracing::warn!(path = %pinned.path.display(), %message, "cannot use ONNX Runtime; WD14 is unavailable");
        RuntimeState::Incompatible {
            library_path: pinned.path.clone(),
            origin: pinned.origin,
            verified: pinned.verified,
            version,
            message,
        }
    };

    let (result, logged_version) = init_from(&pinned.path);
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
        library_path: pinned.path.clone(),
        origin: pinned.origin,
        verified: pinned.verified,
        gpu_available: gpu_available(),
        version,
    });
    tracing::info!(
        path = %pinned.path.display(),
        origin = pinned.origin.as_str(),
        verified = pinned.verified,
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

    /// 测试用的「哈希」：文件内容本身（不必真的计算 SHA-256）。
    fn content(path: &Path) -> io::Result<String> {
        Ok(String::from_utf8_lossy(&fs::read(path)?).into_owned())
    }

    fn found(path: &Path, origin: RuntimeOrigin, verified: bool) -> Option<FoundRuntime> {
        Some(FoundRuntime {
            path: path.to_path_buf(),
            origin,
            verified,
        })
    }

    /// 查找顺序：配置 → ORT_DYLIB_PATH → <data>/runtime → 托管的（核对哈希）→ 可执行文件目录；相对路径与不存在的
    /// 文件跳过。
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
        let in_managed = data
            .join("runtime")
            .join("managed")
            .join("onnxruntime-1.32.0-cpu")
            .join(RUNTIME_LIBRARY_NAME);
        let in_exe = exe.join(RUNTIME_LIBRARY_NAME);
        let managed = Some(ManagedRuntime {
            path: &in_managed,
            sha256: "managed library",
        });
        let find = |c: Option<&Path>, e: Option<&OsStr>| {
            find_runtime_library(c, e, &data, managed, Some(&exe), &content)
        };

        // 什么都没有：None（不会退回到按名称在系统搜索路径中加载）
        assert_eq!(find(None, None), None);
        assert_eq!(find(Some(&configured), Some(env.as_os_str())), None);

        for f in [&configured, &env, &in_data, &in_exe] {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, b"not really a library").unwrap();
        }
        fs::create_dir_all(in_managed.parent().unwrap()).unwrap();
        fs::write(&in_managed, b"managed library").unwrap();
        assert_eq!(
            find(Some(&configured), Some(env.as_os_str())),
            found(&configured, RuntimeOrigin::Configured, false)
        );
        assert_eq!(
            find(None, Some(env.as_os_str())),
            found(&env, RuntimeOrigin::Env, false)
        );
        assert_eq!(
            find(None, Some(OsStr::new(""))),
            found(&in_data, RuntimeOrigin::DataDir, false),
            "空的环境变量视为未设置"
        );
        assert_eq!(
            find(None, None),
            found(&in_data, RuntimeOrigin::DataDir, false)
        );
        fs::remove_file(&in_data).unwrap();
        assert_eq!(
            find(None, None),
            found(&in_managed, RuntimeOrigin::Managed, true),
            "托管的运行库在用户放置的之后"
        );
        // 托管的文件与清单不符（被替换或损坏）：跳过，不加载
        fs::write(&in_managed, b"tampered").unwrap();
        assert_eq!(
            find(None, None),
            found(&in_exe, RuntimeOrigin::ExeDir, false)
        );
        let unreadable =
            |_: &Path| -> io::Result<String> { Err(io::ErrorKind::PermissionDenied.into()) };
        fs::write(&in_managed, b"managed library").unwrap();
        assert_eq!(
            find_runtime_library(None, None, &data, managed, Some(&exe), &unreadable),
            found(&in_exe, RuntimeOrigin::ExeDir, false),
            "无法核对时同样跳过"
        );
        fs::remove_file(&in_managed).unwrap();
        assert_eq!(
            find(None, None),
            found(&in_exe, RuntimeOrigin::ExeDir, false)
        );
        assert_eq!(
            find_runtime_library(None, None, &data, None, None, &content),
            None
        );

        // 相对路径被忽略，即使当前目录下恰好有这个文件
        assert_eq!(
            find(
                Some(Path::new(RUNTIME_LIBRARY_NAME)),
                Some(OsStr::new(RUNTIME_LIBRARY_NAME))
            ),
            found(&in_exe, RuntimeOrigin::ExeDir, false)
        );
        // 不存在的配置路径与目录都跳过
        assert_eq!(
            find(Some(&root.join("missing.so")), Some(root.as_os_str())),
            found(&in_exe, RuntimeOrigin::ExeDir, false)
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
        assert_eq!(
            find_runtime_library(None, None, &root, None, None, &content),
            found(&real, RuntimeOrigin::DataDir, false)
        );
    }

    /// 加载失败时的回退：隐式来源失败且没有固定进程状态时试下一个来源，显式来源失败或进程状态已固定时停下。
    #[test]
    fn fallback_after_failed_loads() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        let data = root.join("data");
        let exe = root.join("bin");
        let configured = root.join("configured.so");
        let in_data = data.join("runtime").join(RUNTIME_LIBRARY_NAME);
        let in_managed = data
            .join("runtime")
            .join("managed")
            .join("onnxruntime-1.32.0-cpu")
            .join(RUNTIME_LIBRARY_NAME);
        let in_exe = exe.join(RUNTIME_LIBRARY_NAME);
        for f in [&configured, &in_data, &in_exe] {
            fs::create_dir_all(f.parent().unwrap()).unwrap();
            fs::write(f, b"old").unwrap();
        }
        fs::create_dir_all(in_managed.parent().unwrap()).unwrap();
        fs::write(&in_managed, b"managed library").unwrap();
        fn lookup<'a>(
            configured: Option<&'a Path>,
            data: &'a Path,
            managed: &'a Path,
            exe: &'a Path,
        ) -> Lookup<'a> {
            Lookup {
                configured,
                env_ort_dylib_path: None,
                data_dir: data,
                managed: Some(ManagedRuntime {
                    path: managed,
                    sha256: "managed library",
                }),
                exe_dir: Some(exe),
            }
        }
        let implicit = lookup(None, &data, &in_managed, &exe);
        let incompatible = |f: &FoundRuntime| RuntimeState::Incompatible {
            library_path: f.path.clone(),
            origin: f.origin,
            verified: f.verified,
            version: Some("1.10.0".into()),
            message: "too old".into(),
        };
        // `Missing` 在这里代表「加载成功」（测试中构造不出真正加载的运行库）
        let run = |l: &Lookup<'_>, ok: Option<RuntimeOrigin>, pinned: bool| {
            let mut attempts = Vec::new();
            let state = locate_with(
                l,
                &content,
                &mut |f| {
                    attempts.push(f.origin);
                    if Some(f.origin) == ok {
                        RuntimeState::Missing
                    } else {
                        incompatible(f)
                    }
                },
                &|| pinned,
            );
            (attempts, state.status(&[]).origin)
        };

        // data_dir 的版本过低：继续试托管的，托管的可以用
        assert_eq!(
            run(&implicit, Some(RuntimeOrigin::Managed), false).0,
            [RuntimeOrigin::DataDir, RuntimeOrigin::Managed]
        );
        // 都不能用：依次试过所有隐式来源，报告第一个失败
        assert_eq!(
            run(&implicit, None, false),
            (
                vec![
                    RuntimeOrigin::DataDir,
                    RuntimeOrigin::Managed,
                    RuntimeOrigin::ExeDir
                ],
                Some(RuntimeOrigin::DataDir)
            )
        );
        // 失败固定了进程状态：不再试别的
        assert_eq!(run(&implicit, None, true).0, [RuntimeOrigin::DataDir]);
        // 显式来源（配置）失败：报告，不回退
        assert_eq!(
            run(
                &lookup(Some(&configured), &data, &in_managed, &exe),
                None,
                false
            ),
            (
                vec![RuntimeOrigin::Configured],
                Some(RuntimeOrigin::Configured)
            )
        );
        // 托管的与清单不符：不加载，跳过
        fs::write(&in_managed, b"tampered").unwrap();
        assert_eq!(
            run(&implicit, None, false).0,
            [RuntimeOrigin::DataDir, RuntimeOrigin::ExeDir]
        );
    }

    /// 托管的运行库经符号链接：与清单状态一样跟随符号链接核对。
    #[test]
    fn managed_lookup_follows_symlinks() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        let data = root.join("data");
        let real = root.join("elsewhere").join("lib.so");
        fs::create_dir_all(real.parent().unwrap()).unwrap();
        fs::write(&real, b"managed library").unwrap();
        let link = data
            .join("runtime")
            .join("managed")
            .join("onnxruntime-1.32.0-cpu")
            .join(RUNTIME_LIBRARY_NAME);
        fs::create_dir_all(link.parent().unwrap()).unwrap();
        if !crate::test_util::try_symlink(&real, &link) {
            return;
        }
        let managed = Some(ManagedRuntime {
            path: &link,
            sha256: "managed library",
        });
        assert_eq!(
            find_runtime_library(None, None, &data, managed, None, &content),
            found(&real, RuntimeOrigin::Managed, true)
        );
        assert!(matches!(
            crate::fetch::check_managed_library(&link, "managed library", &content),
            crate::fetch::ManagedCheck::Matches
        ));
    }

    /// 加载失败（这里是一个不是动态库的文件）转成 runtime_incompatible，不 panic，也不影响之后的尝试。
    #[test]
    fn unloadable_library_is_incompatible() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        let fake = root.join(RUNTIME_LIBRARY_NAME);
        fs::write(&fake, b"definitely not a shared library").unwrap();
        for _ in 0..2 {
            let state = load(&FoundRuntime {
                path: fake.clone(),
                origin: RuntimeOrigin::Managed,
                verified: true,
            });
            let status = state.status(&[]);
            assert_eq!(status.problem, Some(ModelProblem::RuntimeIncompatible));
            assert_eq!(
                (status.origin, status.verified),
                (Some(RuntimeOrigin::Managed), true)
            );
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
