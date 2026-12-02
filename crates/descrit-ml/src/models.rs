//! `descrit_app::Models` 的实现：模型注册表与会话缓存。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use descrit_app::{
    CatalogEntry, CatalogFile, CatalogKind, CatalogState, FetchDone, FetchError, FetchObserver,
    FetchRequest, LoadedSession, ManifestSource, ModelError, ModelInfo, ModelRegistry, Models,
    TagTable, TaggerSession,
};
use descrit_domain::{ExecutionProvider, JobId, ModelProblem};

use crate::catalog::{self, Catalog, RuntimeSpec};
use crate::config::MlConfig;
use crate::fetch::{self, Fetcher, Fs, ManagedCheck, Occupancy, StdFs};
use crate::files::{Stamp, stamp_at};
use crate::registry::{self, ModelEntry};
use crate::runtime::{self, ManagedRuntime, RuntimeState};
use crate::session::{self, LoadRequest, OrtTaggerSession, ShaCache};

/// 按清单安装过、但出现这些问题时，清单项为 damaged（可以重新获取并替换）。
const DAMAGED_PROBLEMS: [ModelProblem; 5] = [
    ModelProblem::FilesMissing,
    ModelProblem::FileRejected,
    ModelProblem::ManifestInvalid,
    ModelProblem::TagsInvalid,
    ModelProblem::ChecksumMismatch,
];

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
    /// 内置清单（测试可以替换）
    catalog: Catalog,
    /// 出站 HTTP 客户端（由组合根注入）；没有时获取总是失败
    net: Option<descrit_net::Client>,
    fs: Arc<dyn Fs>,
    /// 托管运行库的 sha256，按（路径, 文件戳）缓存：扫描时计算清单项状态用（加载前的核对不用缓存）
    managed_sha: Mutex<Option<(PathBuf, Stamp, String)>>,
}

struct State {
    models_dir: PathBuf,
    slots: BTreeMap<String, Slot>,
    /// 扫描时运行库清单项的状态（本平台没有运行库项时为 None）
    runtime_item: Option<CatalogState>,
    /// 扫描时安装位置已被占用、但不是模型目录的清单模型（符号链接、文件或 model_id 不合法的项）
    occupied: BTreeSet<String>,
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

    /// 清单模型的状态：manifest 指向清单中的 sha256 时为 installed（有文件类问题时 damaged），否则 present。
    fn catalog_state(&self, expected_sha256: &str) -> CatalogState {
        let from_catalog = self.entry.manifest == ManifestSource::File
            && self.entry.declared_sha256.as_deref() == Some(expected_sha256);
        if !from_catalog {
            return CatalogState::Present;
        }
        match self.problem() {
            Some((p, _)) if DAMAGED_PROBLEMS.contains(p) => CatalogState::Damaged,
            _ => CatalogState::Installed,
        }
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
        Self::open_full(
            config,
            env_ort_dylib_path,
            exe_dir,
            Catalog::builtin(),
            Arc::new(StdFs),
        )
    }

    /// 同 `open_with`，清单与文件系统操作也由调用方给出（测试用）。
    pub(crate) fn open_full(
        config: MlConfig,
        env_ort_dylib_path: Option<OsString>,
        exe_dir: Option<PathBuf>,
        catalog: Catalog,
        fs: Arc<dyn Fs>,
    ) -> Self {
        let gpu_eps = runtime::configured_gpu_eps(&config.execution_providers);
        let models = Self {
            config,
            env_ort_dylib_path,
            exe_dir,
            gpu_eps,
            runtime: Mutex::new(RuntimeState::Missing),
            state: Mutex::new(State {
                models_dir: PathBuf::new(),
                slots: BTreeMap::new(),
                runtime_item: None,
                occupied: BTreeSet::new(),
            }),
            load_locks: Mutex::new(HashMap::new()),
            sha_cache: ShaCache::default(),
            epoch: Instant::now(),
            catalog,
            net: None,
            fs,
            managed_sha: Mutex::new(None),
        };
        *lock(&models.runtime) = models.locate_runtime();
        let (models_dir, entries) = registry::scan(&models.config.models_dir);
        tracing::info!(models_dir = %models_dir.display(), models = entries.len(), "scanned models");
        {
            let mut state = lock(&models.state);
            state.slots = entries
                .into_iter()
                .map(|e| (e.id.clone(), Slot::new(e)))
                .collect();
            state.models_dir = models_dir;
            models.scan_catalog(&mut state);
        }
        models
    }

    /// 注入出站 HTTP 客户端（自动获取用）。
    #[must_use]
    pub fn with_net(mut self, client: descrit_net::Client) -> Self {
        self.net = Some(client);
        self
    }

    fn managed_library(&self) -> Option<(PathBuf, &RuntimeSpec)> {
        let spec = self.catalog.runtime.as_ref()?;
        Some((fetch::managed_library(&self.config.data_dir, spec), spec))
    }

    /// 查找并加载运行库（托管的运行库加载前核对 SHA-256）。
    fn locate_runtime(&self) -> RuntimeState {
        let managed = self.managed_library();
        runtime::locate_and_load(&runtime::Lookup {
            configured: self.config.onnxruntime.as_deref(),
            env_ort_dylib_path: self.env_ort_dylib_path.as_deref(),
            data_dir: &self.config.data_dir,
            managed: managed.as_ref().map(|(path, spec)| ManagedRuntime {
                path,
                sha256: &spec.library.sha256,
            }),
            exe_dir: self.exe_dir.as_deref(),
        })
    }

    /// 扫描时计算清单项的状态：运行库（托管目录不存在 → not_installed；动态库与清单一致 → installed；
    /// 否则 damaged）与安装位置被别的内容占用的模型。运行库与查找时用同一个判断（`check_managed_library`，
    /// 跟随符号链接）。
    fn scan_catalog(&self, state: &mut State) {
        state.runtime_item = self.managed_library().map(|(path, spec)| {
            let dir = path
                .parent()
                .expect("the managed library is in a directory");
            if fs::symlink_metadata(dir).is_err() {
                return CatalogState::NotInstalled;
            }
            match fetch::check_managed_library(&path, &spec.library.sha256, &|p| {
                self.managed_sha256(p)
            }) {
                ManagedCheck::Matches => CatalogState::Installed,
                ManagedCheck::Unreadable(e) => {
                    tracing::warn!(path = %path.display(), error = %e, "cannot read the managed ONNX Runtime library");
                    CatalogState::Damaged
                }
                _ => CatalogState::Damaged,
            }
        });
        state.occupied = self
            .catalog
            .models
            .iter()
            .filter(|m| {
                !state.slots.contains_key(&m.item_id)
                    && fs::symlink_metadata(state.models_dir.join(&m.item_id)).is_ok()
            })
            .map(|m| m.item_id.clone())
            .collect();
    }

    /// 托管动态库的 SHA-256，按文件戳（大小与修改时间，跟随符号链接）缓存，`rescan` 不必每次重读约 20 MB。
    ///
    /// 局限：大小不变、修改时间在同一个时间戳刻度内的改动，以及运行期间的静默损坏，在文件戳变化或进程重启之前
    /// 看不出来，清单状态可能仍是 installed。这只影响显示的状态：加载前的核对（`runtime::locate_and_load`）
    /// 与获取前的判断不用这个缓存，每次重新计算。
    fn managed_sha256(&self, path: &Path) -> io::Result<String> {
        let stamp = stamp_at(path)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "not a regular file"))?;
        let mut cache = lock(&self.managed_sha);
        if let Some((p, s, sha)) = &*cache
            && p == path
            && *s == stamp
        {
            return Ok(sha.clone());
        }
        let sha = fetch::file_sha256(path)?;
        *cache = Some((path.to_path_buf(), stamp, sha.clone()));
        Ok(sha)
    }

    fn catalog_entries(&self, state: &State) -> Vec<CatalogEntry> {
        let mut out = Vec::new();
        if let (Some((path, spec)), Some(item_state)) = (self.managed_library(), state.runtime_item)
        {
            out.push(CatalogEntry {
                item_id: spec.item_id.clone(),
                kind: CatalogKind::Runtime,
                name: spec.name.clone(),
                version: spec.version.clone(),
                size: spec.package_size,
                license: Some(spec.license.clone()),
                homepage: Some(spec.homepage.clone()),
                sources: self.config.nuget_sources.clone(),
                destination: path.to_string_lossy().into_owned(),
                recommended: true,
                state: item_state,
                files: vec![CatalogFile {
                    name: spec.package_file.clone(),
                    size: spec.package_size,
                }],
            });
        }
        for m in &self.catalog.models {
            let item_state = match state.slots.get(&m.item_id) {
                Some(slot) => slot.catalog_state(&m.model.sha256),
                None if state.occupied.contains(&m.item_id) => CatalogState::Present,
                None => CatalogState::NotInstalled,
            };
            let files = m.files();
            out.push(CatalogEntry {
                item_id: m.item_id.clone(),
                kind: CatalogKind::Model,
                name: m.name.clone(),
                version: m.revision.clone(),
                size: files.iter().map(|f| f.size).sum(),
                license: Some(m.license.clone()),
                homepage: Some(m.homepage()),
                sources: self.config.huggingface_endpoints.clone(),
                destination: state
                    .models_dir
                    .join(&m.item_id)
                    .to_string_lossy()
                    .into_owned(),
                recommended: m.recommended,
                state: item_state,
                files: files
                    .iter()
                    .map(|f| CatalogFile {
                        name: f.name.clone(),
                        size: f.size,
                    })
                    .collect(),
            });
        }
        out
    }

    /// 放置模型前（执行时）判断安装位置：不存在 → 可以放置；是按清单安装过、但已损坏的模型目录 → 可以替换；
    /// 其余（手动放置的模型、符号链接、文件、完好的已安装模型）→ 占用。重新扫描这个目录，不依赖上次扫描的结果；
    /// 加载时才发现的 sha256 不符沿用注册表中的记录（文件没有变化时）。
    fn occupancy(&self, spec: &catalog::ModelSpec, target: &Path) -> Occupancy {
        let Ok(meta) = fs::symlink_metadata(target) else {
            return Occupancy::Free;
        };
        if !meta.is_dir() {
            return Occupancy::Occupied;
        }
        let entry = registry::scan_model(target.to_path_buf(), spec.item_id.clone());
        let mut slot = Slot::new(entry);
        if let Some(prev) = lock(&self.state).slots.get(&spec.item_id)
            && prev.entry.stamps == slot.entry.stamps
            && prev.entry.spec == slot.entry.spec
        {
            slot.load_problem.clone_from(&prev.load_problem);
        }
        match slot.catalog_state(&spec.model.sha256) {
            CatalogState::Installed => Occupancy::Installed,
            CatalogState::Damaged => Occupancy::Damaged,
            _ => Occupancy::Occupied,
        }
    }

    fn fetcher(&self) -> Fetcher<'_> {
        Fetcher {
            client: self.net.as_ref(),
            fs: &*self.fs,
        }
    }

    /// 两处 staging 的根目录。
    fn staging_roots(&self) -> Vec<PathBuf> {
        vec![
            lock(&self.state).models_dir.join(fetch::MODEL_STAGING),
            fetch::managed_root(&self.config.data_dir).join(fetch::RUNTIME_STAGING),
        ]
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
            catalog: self.catalog_entries(&state),
        }
    }

    fn rescan(&self) -> ModelRegistry {
        {
            // 已加载的运行库在进程内不会更换：新安装的托管运行库只在运行库仍不可用时立即生效
            let mut runtime = lock(&self.runtime);
            if !matches!(*runtime, RuntimeState::Ready(_)) {
                *runtime = self.locate_runtime();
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
            self.scan_catalog(&mut state);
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

    fn fetch(
        &self,
        request: &FetchRequest<'_>,
        observer: &mut dyn FetchObserver,
        cancel: &AtomicBool,
    ) -> Result<FetchDone, FetchError> {
        if let Some(spec) = self
            .catalog
            .runtime
            .as_ref()
            .filter(|r| r.item_id == request.item_id)
        {
            return self
                .fetcher()
                .runtime(spec, &self.config.data_dir, request, observer, cancel);
        }
        let spec = self
            .catalog
            .model(request.item_id)
            .ok_or_else(|| FetchError::UnknownItem(request.item_id.to_string()))?;
        let models_dir = lock(&self.state).models_dir.clone();
        self.fetcher().model(
            spec,
            &models_dir,
            &|target| self.occupancy(spec, target),
            request,
            observer,
            cancel,
        )
    }

    fn discard_fetch(&self, job_id: JobId) {
        self.fetcher().discard(&self.staging_roots(), job_id);
    }

    fn sweep_fetch_staging(&self, keep: &[JobId]) -> usize {
        let fetcher = self.fetcher();
        let removed = fetcher.sweep(&self.staging_roots(), keep);
        // 上次没能删除的旧版本（例如当时仍被加载）。只在当前版本已经安装好时删除：否则旧版本可能是唯一能用的
        if let Some((path, spec)) = self.managed_library()
            && matches!(
                fetch::check_managed_library(&path, &spec.library.sha256, &|p| self
                    .managed_sha256(p)),
                ManagedCheck::Matches
            )
        {
            fetcher.remove_other_versions(&fetch::managed_root(&self.config.data_dir), &spec.dir);
        }
        removed
    }
}
