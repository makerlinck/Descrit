//! WD14 标注会话：加载（校验 sha256、读取输入输出）、预处理与推理。

use std::collections::HashMap;
use std::io::Read;
use std::panic::{self, AssertUnwindSafe};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use descrit_app::{ModelError, PreparedInput, RgbaImage, TagTable, TaggerOutput, TaggerSession};
use descrit_domain::{ExecutionProvider, ModelProblem, RatingScores};
use ort::session::Session;
use ort::session::builder::SessionBuilder;
use ort::value::{TensorElementType, TensorRef, ValueType};
use sha2::{Digest, Sha256};

use crate::files::{self, OpenError, Stamp};
use crate::preprocess::preprocess;
use crate::runtime::Runtime;
use crate::tags::{ParsedTags, hex};

/// 单个 ONNX 文件（不带外部数据）的大小上限：protobuf 的 2 GiB。
const MAX_MODEL_BYTES: u64 = 2 * 1024 * 1024 * 1024;
/// 读取模型文件时每次读取（并计算哈希）的块大小。
const READ_CHUNK: usize = 8 * 1024 * 1024;

/// model.onnx 的 sha256，按（真实路径, 大小, 修改时间）缓存在内存中：会话卸载后再次加载时不必重新计算。
#[derive(Default)]
pub(crate) struct ShaCache(Mutex<HashMap<PathBuf, (Stamp, String)>>);

impl ShaCache {
    pub fn get(&self, path: &Path, stamp: Stamp) -> Option<String> {
        let map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.get(path)
            .filter(|(s, _)| *s == stamp)
            .map(|(_, sha)| sha.clone())
    }

    pub fn insert(&self, path: PathBuf, stamp: Stamp, sha256: String) {
        let mut map = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        map.insert(path, (stamp, sha256));
    }
}

/// 加载一个模型会话所需的一切（取自注册表的扫描结果）。
pub(crate) struct LoadRequest<'a> {
    pub model_id: &'a str,
    /// 模型目录（已规范化）
    pub dir: &'a Path,
    /// 模型文件在目录中的相对路径
    pub model_path: &'a Path,
    pub expected_sha256: Option<&'a str>,
    pub tags: Arc<ParsedTags>,
    pub runtime: &'a Runtime,
    /// 依次注册的执行提供方（cpu 在最后）
    pub execution_providers: &'a [ExecutionProvider],
    pub intra_threads: usize,
}

/// 加载失败：问题、说明，以及已经算出的 sha256（校验和不符时界面可以显示实际值）。
#[derive(Debug, thiserror::Error)]
#[error("{} ({message})", problem.as_str())]
pub(crate) struct LoadFailure {
    pub problem: ModelProblem,
    pub message: String,
    pub sha256: Option<String>,
}

impl LoadFailure {
    fn new(problem: ModelProblem, message: impl Into<String>, sha256: Option<String>) -> Self {
        Self {
            problem,
            message: message.into(),
            sha256,
        }
    }
}

/// 读入模型文件并计算 sha256：哈希与加载（`commit_from_memory`）用的是同一份字节，文件在两步之间被替换也不会
/// 加载未校验的内容。代价是加载期间多占约一份模型大小的内存，会话建好后即释放：wd-vit-tagger-v3（379 MB）
/// 实测进程峰值 RSS 933 MB，`commit_from_file` 为 574 MB；加载后常驻内存相同（约 565 MB），加载耗时也相同。
fn read_model(
    dir: &Path,
    model_path: &Path,
    cache: &ShaCache,
) -> Result<(Vec<u8>, String), LoadFailure> {
    let (file, real, stamp) = files::open_in(dir, model_path).map_err(|e| match e {
        OpenError::Missing(m) => LoadFailure::new(ModelProblem::FilesMissing, m, None),
        OpenError::Rejected(m) => LoadFailure::new(ModelProblem::FileRejected, m, None),
        OpenError::Io(m) => LoadFailure::new(ModelProblem::LoadFailed, m, None),
    })?;
    if stamp.size > MAX_MODEL_BYTES {
        return Err(LoadFailure::new(
            ModelProblem::LoadFailed,
            format!(
                "{} is larger than {MAX_MODEL_BYTES} bytes (models with external data are not supported)",
                real.display()
            ),
            None,
        ));
    }
    let cached = cache.get(&real, stamp);
    let mut hasher = cached.is_none().then(Sha256::new);
    let io_failed = |e: std::io::Error| {
        LoadFailure::new(
            ModelProblem::LoadFailed,
            format!("{}: {e}", real.display()),
            None,
        )
    };
    // 一次分配到位（零页按需映射），逐块读入并计算哈希
    let mut bytes = vec![0u8; stamp.size as usize];
    let mut file = file;
    for chunk in bytes.chunks_mut(READ_CHUNK) {
        file.read_exact(chunk).map_err(io_failed)?;
        if let Some(h) = hasher.as_mut() {
            h.update(&*chunk);
        }
    }
    let grown = file.read(&mut [0u8; 1]).map_err(io_failed)? > 0;
    let after = file.metadata().map(|m| Stamp::of(&m)).ok();
    if grown || after != Some(stamp) {
        return Err(LoadFailure::new(
            ModelProblem::LoadFailed,
            format!("{} changed while being read", real.display()),
            None,
        ));
    }
    let sha256 = match (cached, hasher) {
        (Some(sha), _) => sha,
        (None, Some(h)) => {
            let sha = hex(&h.finalize());
            cache.insert(real, stamp, sha.clone());
            sha
        }
        (None, None) => unreachable!("hasher exists when nothing is cached"),
    };
    Ok((bytes, sha256))
}

/// manifest 写了 sha256 时校验（两边都是小写十六进制）。
fn check_sha256(expected: Option<&str>, actual: &str) -> Result<(), LoadFailure> {
    match expected {
        Some(expected) if expected != actual => Err(LoadFailure::new(
            ModelProblem::ChecksumMismatch,
            format!("model sha256 is {actual}, the manifest expects {expected}"),
            Some(actual.to_string()),
        )),
        _ => Ok(()),
    }
}

/// 加载会话。所有错误都转成 `LoadFailure`，ort 的 panic 也会被捕获。
pub(crate) fn load(
    req: &LoadRequest<'_>,
    cache: &ShaCache,
    epoch: Instant,
) -> Result<OrtTaggerSession, LoadFailure> {
    let (bytes, sha256) = read_model(req.dir, req.model_path, cache)?;
    check_sha256(req.expected_sha256, &sha256)?;
    let failed =
        |message: String| LoadFailure::new(ModelProblem::LoadFailed, message, Some(sha256.clone()));
    let built = panic::catch_unwind(AssertUnwindSafe(|| {
        build_session(
            &bytes,
            req.runtime,
            req.execution_providers,
            req.intra_threads,
        )
    }));
    drop(bytes);
    let (session, ep) = match built {
        Ok(Ok(s)) => s,
        Ok(Err(e)) => return Err(failed(format!("cannot create the session: {e}"))),
        Err(_) => return Err(failed("creating the session panicked".into())),
    };
    let io = Io::of(&session, req.tags.rows).map_err(failed)?;
    Ok(OrtTaggerSession {
        version: format!("{}@{}", req.model_id, &sha256[..12]),
        sha256,
        execution_provider: ep,
        input_name: io.input,
        output_name: io.output,
        input_size: io.input_size,
        tags: req.tags.clone(),
        session: Mutex::new(session),
        epoch,
        last_used: AtomicU64::new(elapsed_ms(epoch)),
    })
}

fn build_session(
    bytes: &[u8],
    runtime: &Runtime,
    eps: &[ExecutionProvider],
    intra_threads: usize,
) -> Result<(Session, ExecutionProvider), String> {
    // 算子内线程空闲时不自旋等待：服务进程里同时有解码、预处理与 HTTP 请求，自旋的线程与它们争用 CPU，
    // 在笔记本上还占用功耗预算。实测（i7-12700H、WSL2、80 张图交替各跑两次）持续吞吐高约 8%。
    let mut builder = Session::builder(&runtime.env)
        .map_err(|e| e.to_string())?
        .with_inter_threads(1)
        .map_err(|e| e.to_string())?
        .with_intra_op_spinning(false)
        .map_err(|e| e.to_string())?;
    if intra_threads > 0 {
        builder = builder
            .with_intra_threads(intra_threads)
            .map_err(|e| e.to_string())?;
    }
    let (mut builder, ep) = register_execution_providers(builder, eps);
    let session = builder
        .commit_from_memory(bytes)
        .map_err(|e| e.to_string())?;
    Ok((session, ep))
}

/// 按顺序注册 GPU 执行提供方，注册失败的记一条警告后跳过；返回第一个注册成功的（都失败时为 cpu）。
#[cfg(feature = "gpu")]
fn register_execution_providers(
    mut builder: SessionBuilder,
    eps: &[ExecutionProvider],
) -> (SessionBuilder, ExecutionProvider) {
    let mut active = ExecutionProvider::Cpu;
    for &ep in eps {
        let dispatch = match ep {
            ExecutionProvider::Cpu => continue,
            ExecutionProvider::Cuda => ort::ep::CUDA::default().build(),
            ExecutionProvider::DirectMl => {
                // DirectML 不支持内存模式优化（ONNX Runtime 文档）
                builder = builder
                    .with_memory_pattern(false)
                    .unwrap_or_else(|e| e.recover());
                ort::ep::DirectML::default().build()
            }
            ExecutionProvider::CoreMl => ort::ep::CoreML::default().build(),
        };
        builder = match builder.with_execution_providers([dispatch.error_on_failure()]) {
            Ok(b) => {
                if active == ExecutionProvider::Cpu {
                    active = ep;
                }
                b
            }
            Err(e) => {
                tracing::warn!(execution_provider = ep.as_str(), error = %e, "cannot register execution provider; skipped");
                e.recover()
            }
        };
    }
    (builder, active)
}

#[cfg(not(feature = "gpu"))]
fn register_execution_providers(
    builder: SessionBuilder,
    _eps: &[ExecutionProvider],
) -> (SessionBuilder, ExecutionProvider) {
    (builder, ExecutionProvider::Cpu)
}

/// 从会话中读出的输入输出。
struct Io {
    input: String,
    input_size: u32,
    output: String,
}

impl Io {
    /// 输入：唯一、NHWC、float32、高宽相等且固定，batch 维为 1 或动态；输出：第一个输出，float32，
    /// 除 batch 维以外的元素数等于标签表行数（维度是动态的时候在推理时检查）。
    fn of(session: &Session, rows: usize) -> Result<Self, String> {
        let [input] = session.inputs() else {
            return Err(format!(
                "the model must have exactly one input, got {}",
                session.inputs().len()
            ));
        };
        let ValueType::Tensor { ty, shape, .. } = input.dtype() else {
            return Err(format!("input {:?} is not a tensor", input.name()));
        };
        if *ty != TensorElementType::Float32 {
            return Err(format!(
                "input {:?} must be float32, got {ty:?}",
                input.name()
            ));
        }
        let &[n, h, w, c] = &shape[..] else {
            return Err(format!(
                "input {:?} must be NHWC (rank 4), got shape {shape:?}",
                input.name()
            ));
        };
        if !(n == 1 || n < 0) || c != 3 || h <= 0 || h != w {
            return Err(format!(
                "input {:?} must have shape [batch, size, size, 3] with a fixed square size, got {shape:?}",
                input.name()
            ));
        }
        let input_size = u32::try_from(h).map_err(|_| format!("input size {h} is too large"))?;

        let Some(output) = session.outputs().first() else {
            return Err("the model has no outputs".into());
        };
        let ValueType::Tensor { ty, shape, .. } = output.dtype() else {
            return Err(format!("output {:?} is not a tensor", output.name()));
        };
        if *ty != TensorElementType::Float32 {
            return Err(format!(
                "output {:?} must be float32, got {ty:?}",
                output.name()
            ));
        }
        let dims = shape.get(1..).unwrap_or_default();
        if !dims.is_empty() && dims.iter().all(|d| *d >= 0) {
            let len: i64 = dims.iter().product();
            if len != rows as i64 {
                return Err(format!(
                    "output {:?} has {len} values per image, the tag table has {rows} rows",
                    output.name()
                ));
            }
        }
        Ok(Self {
            input: input.name().to_string(),
            input_size,
            output: output.name().to_string(),
        })
    }
}

fn elapsed_ms(epoch: Instant) -> u64 {
    u64::try_from(epoch.elapsed().as_millis()).unwrap_or(u64::MAX)
}

/// 加载好的 WD14 会话。`Session::run` 需要 `&mut`，用互斥锁串行化同一会话上的推理
/// （ONNX Runtime 在一次推理内部已经用满算子内线程）。
pub(crate) struct OrtTaggerSession {
    version: String,
    pub sha256: String,
    execution_provider: ExecutionProvider,
    input_name: String,
    output_name: String,
    pub input_size: u32,
    tags: Arc<ParsedTags>,
    session: Mutex<Session>,
    epoch: Instant,
    /// 最近一次使用（取会话或推理）的时间，相对 `epoch` 的毫秒数
    last_used: AtomicU64,
}

impl OrtTaggerSession {
    pub fn touch(&self) {
        self.last_used
            .store(elapsed_ms(self.epoch), Ordering::Relaxed);
    }

    /// 自最近一次使用以来的毫秒数。
    pub fn idle_ms(&self) -> u64 {
        elapsed_ms(self.epoch).saturating_sub(self.last_used.load(Ordering::Relaxed))
    }
}

impl TaggerSession for OrtTaggerSession {
    fn version(&self) -> &str {
        &self.version
    }

    fn execution_provider(&self) -> ExecutionProvider {
        self.execution_provider
    }

    fn tags(&self) -> &TagTable {
        &self.tags.table
    }

    fn prepare(&self, image: &RgbaImage) -> Result<PreparedInput, ModelError> {
        let expected = u64::from(image.width) * u64::from(image.height) * 4;
        if image.width == 0 || image.height == 0 || image.pixels.len() as u64 != expected {
            return Err(ModelError::Inference(format!(
                "invalid RGBA buffer: {}x{} with {} bytes",
                image.width,
                image.height,
                image.pixels.len()
            )));
        }
        Ok(preprocess(image, self.input_size))
    }

    fn infer(&self, input: &PreparedInput) -> Result<TaggerOutput, ModelError> {
        let size = self.input_size as usize;
        if input.shape != [1, size, size, 3] || input.data.len() != size * size * 3 {
            return Err(ModelError::Inference(format!(
                "input shape {:?} does not match [1, {size}, {size}, 3]",
                input.shape
            )));
        }
        self.touch();
        let tensor = TensorRef::from_array_view((input.shape.as_slice(), input.data.as_slice()))
            .map_err(|e| ModelError::Inference(e.to_string()))?;
        let mut session = self.session.lock().unwrap_or_else(PoisonError::into_inner);
        let outputs = session
            .run(ort::inputs![self.input_name.as_str() => tensor])
            .map_err(|e| ModelError::Inference(e.to_string()))?;
        let value = outputs.get(&self.output_name).ok_or_else(|| {
            ModelError::Inference(format!("output {:?} is missing", self.output_name))
        })?;
        let (_, scores) = value
            .try_extract_tensor::<f32>()
            .map_err(|e| ModelError::Inference(e.to_string()))?;
        if scores.len() != self.tags.rows {
            return Err(ModelError::Inference(format!(
                "the model returned {} scores, the tag table has {} rows",
                scores.len(),
                self.tags.rows
            )));
        }
        let pick = |i: u32| scores[i as usize];
        let [g, s, q, e] = self.tags.rating_index.map(|i| f64::from(pick(i)));
        let out = TaggerOutput {
            scores: self.tags.score_index.iter().map(|&i| pick(i)).collect(),
            rating: RatingScores {
                general: g,
                sensitive: s,
                questionable: q,
                explicit: e,
            },
        };
        drop(outputs);
        drop(session);
        self.touch();
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha_cache_is_keyed_by_path_size_and_mtime() {
        let cache = ShaCache::default();
        let t = std::time::SystemTime::UNIX_EPOCH;
        let stamp = Stamp {
            size: 3,
            modified: Some(t),
        };
        let path = PathBuf::from("/m/model.onnx");
        assert_eq!(cache.get(&path, stamp), None);
        cache.insert(path.clone(), stamp, "abc".into());
        assert_eq!(cache.get(&path, stamp).as_deref(), Some("abc"));
        assert_eq!(
            cache.get(
                &path,
                Stamp {
                    size: 4,
                    modified: Some(t)
                }
            ),
            None,
            "大小变了"
        );
        assert_eq!(
            cache.get(
                &path,
                Stamp {
                    size: 3,
                    modified: Some(t + std::time::Duration::from_secs(1))
                }
            ),
            None,
            "修改时间变了"
        );
        assert_eq!(cache.get(Path::new("/other"), stamp), None);
    }

    /// 读取模型文件：哈希与读入的字节一致；按文件戳缓存（文件戳不变时不再计算）；校验和不符为 checksum_mismatch。
    #[test]
    fn reads_hashes_and_verifies_model_files() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = files::canonicalize(tmp.path()).unwrap();
        let content: Vec<u8> = (0..3 * 1024 * 1024 + 17u32)
            .map(|i| (i % 251) as u8)
            .collect();
        std::fs::write(dir.join("model.onnx"), &content).unwrap();
        let cache = ShaCache::default();
        let (bytes, sha) = read_model(&dir, Path::new("model.onnx"), &cache).unwrap();
        assert_eq!(bytes, content);
        assert_eq!(sha, crate::tags::sha256_hex(&content));
        let stamp = files::stamp_at(&dir.join("model.onnx")).unwrap();
        assert_eq!(cache.get(&dir.join("model.onnx"), stamp), Some(sha.clone()));

        // 缓存命中时不重新计算：换一条缓存值，读到的仍是文件内容，sha256 取缓存
        cache.insert(dir.join("model.onnx"), stamp, "cached".into());
        let (bytes, cached) = read_model(&dir, Path::new("model.onnx"), &cache).unwrap();
        assert_eq!((bytes.len(), cached.as_str()), (content.len(), "cached"));

        assert!(check_sha256(None, &sha).is_ok());
        assert!(check_sha256(Some(&sha), &sha).is_ok());
        let err = check_sha256(Some(&"0".repeat(64)), &sha).unwrap_err();
        assert_eq!(err.problem, ModelProblem::ChecksumMismatch);
        assert_eq!(err.sha256.as_deref(), Some(sha.as_str()));

        let missing = read_model(&dir, Path::new("other.onnx"), &cache).unwrap_err();
        assert_eq!(missing.problem, ModelProblem::FilesMissing);

        // 指向模型目录之外的符号链接：拒绝（file_rejected），不是「缺失」
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("model.onnx"), &content).unwrap();
        if crate::test_util::try_symlink(
            &outside.path().join("model.onnx"),
            &dir.join("linked.onnx"),
        ) {
            let rejected = read_model(&dir, Path::new("linked.onnx"), &cache).unwrap_err();
            assert_eq!(rejected.problem, ModelProblem::FileRejected);
            assert!(
                rejected.message.contains("real files or hard links"),
                "{}",
                rejected.message
            );
        }
    }
}
