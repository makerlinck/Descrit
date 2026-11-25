//! `descrit_app::Models` 的实现：模型注册表与会话缓存。

use std::collections::{BTreeMap, HashMap};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use descrit_app::{
    LoadedSession, ModelError, ModelInfo, ModelRegistry, Models, TagTable, TaggerSession,
};
use descrit_domain::{ExecutionProvider, ModelProblem};

use crate::config::MlConfig;
use crate::registry::{self, ModelEntry};
use crate::runtime::{self, RuntimeState};
use crate::session::{self, LoadRequest, OrtTaggerSession, ShaCache};

/// 基于 ONNX Runtime 的模型注册表（`descrit_app::Models`）。
///
/// - 打开时扫描一次模型目录、尝试加载一次运行库；之后 `rescan` 重新扫描（运行库仍不可用时也再试一次）；
/// - 会话按需加载、跨任务复用；同一模型并发请求时只加载一次（每个模型一把加载锁，加载期间不阻塞注册表的读取）；
/// - 加载失败的问题留在模型上，直到重新扫描或模型文件变化（manifest、模型、标签表任一的大小或修改时间改变）；
/// - 空闲卸载只卸载没有被任何调用方持有的会话：标注任务持有会话期间不会被卸载后又重复加载。
pub struct OrtModels {
    config: MlConfig,
    env_ort_dylib_path: Option<OsString>,
    exe_dir: Option<PathBuf>,
    gpu_eps: Vec<ExecutionProvider>,
    runtime: Mutex<RuntimeState>,
    state: Mutex<State>,
    load_locks: Mutex<HashMap<String, Arc<Mutex<()>>>>,
    sha_cache: ShaCache,
    epoch: Instant,
}

struct State {
    models_dir: PathBuf,
    slots: BTreeMap<String, Slot>,
}

struct Slot {
    entry: ModelEntry,
    session: Option<Arc<OrtTaggerSession>>,
    /// 最近一次加载失败的问题（重新扫描或文件变化时清除）
    load_problem: Option<(ModelProblem, String)>,
    /// 最近一次加载时算出的 sha256 与输入边长（模型文件不变时一直保留）
    sha256: Option<String>,
    input_size: Option<u32>,
}

impl Slot {
    fn new(entry: ModelEntry) -> Self {
        Self {
            entry,
            session: None,
            load_problem: None,
            sha256: None,
            input_size: None,
        }
    }

    /// 新的扫描结果替换旧的：模型文件没变时保留 sha256 与输入边长；三个文件都没变时保留已加载的会话。
    fn replace(prev: Slot, entry: ModelEntry) -> Self {
        let mut slot = Self::new(entry);
        let same_model = prev.entry.spec.model_path == slot.entry.spec.model_path
            && prev.entry.stamps.model == slot.entry.stamps.model
            && slot.entry.stamps.model.is_some();
        if same_model {
            slot.sha256 = prev.sha256;
            slot.input_size = prev.input_size;
        }
        if let Some(session) = prev.session {
            if same_model
                && prev.entry.stamps == slot.entry.stamps
                && prev.entry.spec == slot.entry.spec
                && slot.entry.problem.is_none()
            {
                slot.session = Some(session);
            } else {
                tracing::info!(model_id = %slot.entry.id, "model files changed; session unloaded");
            }
        }
        slot
    }

    fn problem(&self) -> Option<&(ModelProblem, String)> {
        self.entry.problem.as_ref().or(self.load_problem.as_ref())
    }

    fn info(&self) -> ModelInfo {
        let e = &self.entry;
        ModelInfo {
            model_id: e.id.clone(),
            name: e.spec.name.clone(),
            path: e.dir.to_string_lossy().into_owned(),
            manifest: e.manifest,
            problem: self.problem().map(|(p, _)| *p),
            sha256: self.sha256.clone(),
            input_size: self.input_size,
            tag_count: e.tags.as_ref().map(|t| t.tag_count()),
            thresholds: e.spec.thresholds,
            tags_sha256: e.tags_sha256.clone(),
            loaded: self.session.is_some(),
            license: e.spec.license.clone(),
            source_url: e.spec.source_url.clone(),
        }
    }

    /// 未加载的模型在使用前确认文件没有变化；变化了就重新扫描这一个目录（清除之前的加载问题）。
    fn refresh_if_changed(&mut self) {
        if self.session.is_some() || self.entry.current_stamps() == self.entry.stamps {
            return;
        }
        tracing::info!(model_id = %self.entry.id, "model files changed; rescanning the model directory");
        let entry = registry::scan_model(self.entry.dir.clone(), self.entry.id.clone());
        let prev = std::mem::replace(self, Slot::new(entry.clone()));
        *self = Slot::replace(prev, entry);
    }

    fn loaded(&self) -> Option<Arc<OrtTaggerSession>> {
        let s = self.session.as_ref()?;
        s.touch();
        Some(s.clone())
    }
}

fn unavailable((problem, message): &(ModelProblem, String)) -> ModelError {
    ModelError::Unavailable {
        problem: *problem,
        message: message.clone(),
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(PoisonError::into_inner)
}

impl OrtModels {
    /// 打开注册表：读取 `ORT_DYLIB_PATH` 与可执行文件所在目录，查找并加载一次运行库，扫描一次模型目录。
    /// 从不失败：运行库与模型的问题都变成状态（服务在没有运行库时照常启动）。
    pub fn open(config: MlConfig) -> Self {
        let env = std::env::var_os("ORT_DYLIB_PATH");
        let exe_dir = std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(Path::to_path_buf));
        Self::open_with(config, env, exe_dir)
    }

    /// 同 `open`，但查找运行库用的环境变量与可执行文件目录由调用方给出（测试用）。
    pub(crate) fn open_with(
        config: MlConfig,
        env_ort_dylib_path: Option<OsString>,
        exe_dir: Option<PathBuf>,
    ) -> Self {
        let gpu_eps = runtime::configured_gpu_eps(&config.execution_providers);
        let runtime = runtime::locate_and_load(
            config.onnxruntime.as_deref(),
            env_ort_dylib_path.as_deref(),
            &config.data_dir,
            exe_dir.as_deref(),
        );
        let (models_dir, entries) = registry::scan(&config.models_dir);
        tracing::info!(models_dir = %models_dir.display(), models = entries.len(), "scanned models");
        let slots = entries
            .into_iter()
            .map(|e| (e.id.clone(), Slot::new(e)))
            .collect();
        Self {
            config,
            env_ort_dylib_path,
            exe_dir,
            gpu_eps,
            runtime: Mutex::new(runtime),
            state: Mutex::new(State { models_dir, slots }),
            load_locks: Mutex::new(HashMap::new()),
            sha_cache: ShaCache::default(),
            epoch: Instant::now(),
        }
    }

    fn load_lock(&self, model_id: &str) -> Arc<Mutex<()>> {
        lock(&self.load_locks)
            .entry(model_id.to_string())
            .or_default()
            .clone()
    }

    /// 已加载的会话；模型没有注册时为 NotFound。
    fn loaded(&self, model_id: &str) -> Result<Option<Arc<OrtTaggerSession>>, ModelError> {
        let state = lock(&self.state);
        let slot = state
            .slots
            .get(model_id)
            .ok_or_else(|| ModelError::NotFound(model_id.to_string()))?;
        Ok(slot.loaded())
    }

    fn load(&self, model_id: &str) -> Result<LoadedSession, ModelError> {
        let entry = {
            let mut state = lock(&self.state);
            let slot = state
                .slots
                .get_mut(model_id)
                .ok_or_else(|| ModelError::NotFound(model_id.to_string()))?;
            if let Some(s) = slot.loaded() {
                return Ok(LoadedSession {
                    session: s,
                    load_ms: None,
                });
            }
            slot.refresh_if_changed();
            if let Some(p) = slot.problem() {
                return Err(unavailable(p));
            }
            slot.entry.clone()
        };
        let runtime = match &*lock(&self.runtime) {
            RuntimeState::Ready(rt) => rt.clone(),
            other => {
                return Err(unavailable(
                    &other
                        .problem()
                        .expect("an unavailable runtime has a problem"),
                ));
            }
        };
        let tags = entry
            .tags
            .clone()
            .expect("a model without problems has a tag table");
        let eps = runtime.session_eps(&self.gpu_eps);
        let started = Instant::now();
        let result = session::load(
            &LoadRequest {
                model_id,
                dir: &entry.dir,
                model_path: &entry.spec.model_path,
                expected_sha256: entry.spec.model_sha256.as_deref(),
                tags,
                runtime: &runtime,
                execution_providers: &eps,
                intra_threads: self.config.intra_threads,
            },
            &self.sha_cache,
            self.epoch,
        );
        let load_ms = started.elapsed().as_secs_f64() * 1000.0;

        let mut state = lock(&self.state);
        // 加载期间可能重新扫描过：只有文件没变时才把结果记到注册表上
        let slot = state
            .slots
            .get_mut(model_id)
            .filter(|s| s.entry.stamps == entry.stamps && s.entry.spec == entry.spec);
        match result {
            Ok(s) => {
                tracing::info!(
                    model_id,
                    load_ms = format!("{load_ms:.0}"),
                    execution_provider = s.execution_provider().as_str(),
                    version = s.version(),
                    "loaded model session"
                );
                let s = Arc::new(s);
                if let Some(slot) = slot {
                    slot.sha256 = Some(s.sha256.clone());
                    slot.input_size = Some(s.input_size);
                    slot.load_problem = None;
                    slot.session = Some(s.clone());
                }
                Ok(LoadedSession {
                    session: s,
                    load_ms: Some(load_ms),
                })
            }
            Err(f) => {
                tracing::warn!(model_id, problem = f.problem.as_str(), message = %f.message, "cannot load model session");
                let problem = (f.problem, f.message);
                let err = unavailable(&problem);
                if let Some(slot) = slot {
                    if f.sha256.is_some() {
                        slot.sha256 = f.sha256;
                    }
                    slot.load_problem = Some(problem);
                }
                Err(err)
            }
        }
    }
}

impl Models for OrtModels {
    fn registry(&self) -> ModelRegistry {
        let runtime = lock(&self.runtime).status(&self.gpu_eps);
        let state = lock(&self.state);
        ModelRegistry {
            models_dir: state.models_dir.to_string_lossy().into_owned(),
            runtime,
            models: state.slots.values().map(Slot::info).collect(),
        }
    }

    fn rescan(&self) -> ModelRegistry {
        {
            let mut runtime = lock(&self.runtime);
            if !matches!(*runtime, RuntimeState::Ready(_)) {
                *runtime = runtime::locate_and_load(
                    self.config.onnxruntime.as_deref(),
                    self.env_ort_dylib_path.as_deref(),
                    &self.config.data_dir,
                    self.exe_dir.as_deref(),
                );
            }
        }
        let (models_dir, entries) = registry::scan(&self.config.models_dir);
        {
            let mut state = lock(&self.state);
            let mut old = std::mem::take(&mut state.slots);
            for entry in entries {
                let slot = match old.remove(&entry.id) {
                    Some(prev) => Slot::replace(prev, entry),
                    None => Slot::new(entry),
                };
                state.slots.insert(slot.entry.id.clone(), slot);
            }
            for (id, slot) in old {
                if slot.session.is_some() {
                    tracing::info!(model_id = %id, "model directory removed; session unloaded");
                }
            }
            state.models_dir = models_dir;
        }
        self.registry()
    }

    fn tag_table(&self, model_id: &str) -> Result<TagTable, ModelError> {
        let mut state = lock(&self.state);
        let slot = state
            .slots
            .get_mut(model_id)
            .ok_or_else(|| ModelError::NotFound(model_id.to_string()))?;
        // 会话已加载时给出与会话一致的标签表
        if let Some(s) = &slot.session {
            return Ok(s.tags().clone());
        }
        slot.refresh_if_changed();
        match (&slot.entry.tags, &slot.entry.problem) {
            (Some(tags), _) => Ok(tags.table.clone()),
            (None, Some(p)) => Err(unavailable(p)),
            (None, None) => Err(ModelError::Unavailable {
                problem: ModelProblem::TagsInvalid,
                message: "the tag table could not be read".into(),
            }),
        }
    }

    fn session(&self, model_id: &str) -> Result<LoadedSession, ModelError> {
        if let Some(s) = self.loaded(model_id)? {
            return Ok(LoadedSession {
                session: s,
                load_ms: None,
            });
        }
        // 同一模型只加载一次：拿到加载锁之后（其它调用方可能刚加载完）再看一次
        let gate = self.load_lock(model_id);
        let _guard = lock(&gate);
        self.load(model_id)
    }

    fn unload_idle(&self) -> Vec<String> {
        let threshold = self.config.model_idle_unload.as_millis();
        let mut state = lock(&self.state);
        let mut out = Vec::new();
        for (id, slot) in &mut state.slots {
            let idle = slot
                .session
                .as_ref()
                .is_some_and(|s| Arc::strong_count(s) == 1 && u128::from(s.idle_ms()) >= threshold);
            if idle {
                slot.session = None;
                tracing::info!(model_id = %id, "unloaded idle model session");
                out.push(id.clone());
            }
        }
        out
    }
}
