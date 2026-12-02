//! 扫描模型目录：`<models_dir>/<model_id>/`。扫描只读 manifest 与标签表，不读模型文件的内容。
//!
//! - 目录名必须符合 `valid_model_id`，否则跳过（记一条日志）；
//! - **跳过符号链接**（包括 Windows 的目录联接）与不是目录的项：模型目录必须真实位于 `models_dir` 中，
//!   这样「文件解析后仍须在模型目录内」的限制才有意义；
//! - 模型目录中的文件（manifest、模型、标签表）可以是符号链接，但解析后必须仍在该模型目录内。

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use descrit_app::ManifestSource;
use descrit_domain::{ModelProblem, valid_model_id};

use crate::files::{self, OpenError, Stamp, canonicalize, stamp_at};
use crate::manifest::{MANIFEST_FILE, MANIFEST_MAX_BYTES, ModelSpec, declared_model_sha256};
use crate::tags::{self, ParsedTags, sha256_hex};

/// 标签表的大小上限（WD14 v3 的标签表约 300 KB）。
const TAGS_MAX_BYTES: u64 = 64 * 1024 * 1024;

/// manifest、模型文件与标签表的文件戳（None 表示不存在）。任何一项变化都视为模型已改变。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stamps {
    pub manifest: Option<Stamp>,
    pub model: Option<Stamp>,
    pub tags: Option<Stamp>,
}

/// 一个模型目录的扫描结果。
#[derive(Clone, Debug)]
pub(crate) struct ModelEntry {
    pub id: String,
    /// 模型目录（已规范化）
    pub dir: PathBuf,
    pub manifest: ManifestSource,
    /// manifest 无效时为按默认值推断的规格（只用于显示名称与阈值）
    pub spec: ModelSpec,
    /// 扫描发现的问题（manifest、文件、标签表）
    pub problem: Option<(ModelProblem, String)>,
    pub tags: Option<Arc<ParsedTags>>,
    /// 标签表文件的 sha256；无法读取时为 None
    pub tags_sha256: Option<String>,
    /// manifest 中 `files.model.sha256` 的值（manifest 不合法时也尽量读出）
    pub declared_sha256: Option<String>,
    pub stamps: Stamps,
}

impl ModelEntry {
    /// 磁盘上当前的文件戳（与扫描时比较，判断文件是否变化）。
    pub fn current_stamps(&self) -> Stamps {
        Stamps {
            manifest: stamp_at(&self.dir.join(MANIFEST_FILE)),
            model: stamp_at(&self.dir.join(&self.spec.model_path)),
            tags: stamp_at(&self.dir.join(&self.spec.tags_path)),
        }
    }
}

/// 扫描模型目录。返回模型目录的绝对路径与按 model_id 升序的模型。
pub(crate) fn scan(models_dir: &Path) -> (PathBuf, Vec<ModelEntry>) {
    let dir = canonicalize(models_dir)
        .or_else(|_| std::path::absolute(models_dir))
        .unwrap_or_else(|_| models_dir.to_path_buf());
    let read = match fs::read_dir(&dir) {
        Ok(r) => r,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            tracing::info!(models_dir = %dir.display(), "models directory does not exist");
            return (dir, Vec::new());
        }
        Err(e) => {
            tracing::warn!(models_dir = %dir.display(), error = %e, "cannot read the models directory");
            return (dir, Vec::new());
        }
    };
    let mut out = Vec::new();
    for item in read {
        let item = match item {
            Ok(i) => i,
            Err(e) => {
                tracing::warn!(models_dir = %dir.display(), error = %e, "cannot read a models directory entry");
                continue;
            }
        };
        let raw = item.file_name();
        let Some(name) = raw.to_str() else {
            tracing::warn!(name = ?raw, "model directory name is not UTF-8; skipped");
            continue;
        };
        if !valid_model_id(name) {
            if name.starts_with('.') {
                tracing::debug!(name, "hidden entry in the models directory; skipped");
            } else {
                tracing::warn!(
                    name,
                    "not a valid model id (^[a-z0-9][a-z0-9._-]{{0,63}}$); skipped"
                );
            }
            continue;
        }
        match item.file_type() {
            Ok(t) if t.is_symlink() => {
                tracing::warn!(
                    model_id = name,
                    "symlinked model directories are not supported; skipped"
                );
            }
            Ok(t) if t.is_dir() => out.push(scan_model(dir.join(name), name.to_string())),
            Ok(_) => tracing::debug!(name, "not a directory; skipped"),
            Err(e) => tracing::warn!(name, error = %e, "cannot read the entry type; skipped"),
        }
    }
    out.sort_by(|a, b| a.id.cmp(&b.id));
    for m in &out {
        if let Some((problem, message)) = &m.problem {
            tracing::warn!(model_id = %m.id, problem = problem.as_str(), %message, "model is unavailable");
        }
    }
    (dir, out)
}

/// 扫描一个模型目录（`dir` 已规范化）。
pub(crate) fn scan_model(dir: PathBuf, id: String) -> ModelEntry {
    let manifest_path = dir.join(MANIFEST_FILE);
    let has_manifest = fs::symlink_metadata(&manifest_path).is_ok();
    let mut problem = None;
    let mut declared_sha256 = None;
    let (manifest, spec) = if has_manifest {
        let read = files::read_in(&dir, Path::new(MANIFEST_FILE), MANIFEST_MAX_BYTES)
            .map_err(|e| format!("{MANIFEST_FILE}: {}", e.message()));
        if let Ok((bytes, _)) = &read {
            declared_sha256 = declared_model_sha256(bytes);
        }
        match read.and_then(|(bytes, _)| ModelSpec::parse(&bytes, &id)) {
            Ok(spec) => (ManifestSource::File, spec),
            Err(message) => {
                problem = Some((ModelProblem::ManifestInvalid, message));
                (ManifestSource::File, ModelSpec::inferred(&id))
            }
        }
    } else {
        (ManifestSource::Inferred, ModelSpec::inferred(&id))
    };
    let mut entry = ModelEntry {
        stamps: Stamps {
            manifest: stamp_at(&manifest_path),
            model: stamp_at(&dir.join(&spec.model_path)),
            tags: stamp_at(&dir.join(&spec.tags_path)),
        },
        id,
        dir,
        manifest,
        spec,
        problem: None,
        tags: None,
        tags_sha256: None,
        declared_sha256,
    };
    if problem.is_some() {
        entry.problem = problem;
        return entry;
    }

    // 模型文件：只确认存在、在模型目录内，不读内容（sha256 在首次加载时计算）
    let model_problem = match files::resolve_in(&entry.dir, &entry.spec.model_path) {
        Ok(_) => None,
        Err(OpenError::Rejected(m)) => Some((ModelProblem::FileRejected, m)),
        Err(e) => Some((ModelProblem::FilesMissing, e.message().to_string())),
    };
    // 标签表：读取、校验（manifest 写了 sha256 时）、解析
    let tags_problem = match files::read_in(&entry.dir, &entry.spec.tags_path, TAGS_MAX_BYTES) {
        Err(OpenError::Missing(m)) => Some((ModelProblem::FilesMissing, m)),
        Err(OpenError::Rejected(m)) => Some((ModelProblem::FileRejected, m)),
        Err(OpenError::Io(m)) => Some((ModelProblem::TagsInvalid, m)),
        Ok((bytes, stamp)) => {
            entry.stamps.tags = Some(stamp);
            let sha = sha256_hex(&bytes);
            entry.tags_sha256 = Some(sha.clone());
            match &entry.spec.tags_sha256 {
                Some(expected) if *expected != sha => Some((
                    ModelProblem::ChecksumMismatch,
                    format!("tag table sha256 is {sha}, the manifest expects {expected}"),
                )),
                _ => match tags::parse(&bytes, entry.spec.verbatim_list) {
                    Ok(parsed) => {
                        entry.tags = Some(Arc::new(parsed));
                        None
                    }
                    Err(m) => Some((
                        ModelProblem::TagsInvalid,
                        format!("{}: {m}", entry.spec.tags_path.display()),
                    )),
                },
            }
        }
    };
    entry.problem = model_problem.or(tags_problem);
    entry
}
