//! 数据集、成员、目标与构建（契约 `/api/datasets*`、`/api/targets*`、`/api/builds*`；plans/M3-datasets.md §3.4.3）。
//!
//! - 成员是数据集自己保存的资源 ID 列表：新建时取选择结果中的 active 资源，之后加入或移除，与集合无关；
//! - 新建构建在一个事务内冻结快照（active 成员的当前修订），为每个目标写一个 queued 的运行与一个 compile 任务；
//! - 删除构建、目标或数据集时，下属的运行、产物、修补（目标、数据集）与导出记录一并删除，修补的 patch_stale
//!   问题随之重新判断。

use descrit_domain::compile::{self, Bindings, TargetProblem};
use descrit_domain::{
    AssetId, BUILD_LABEL_MAX_CHARS, BUILD_NOTE_MAX_CHARS, BuildId, DATASET_DESCRIPTION_MAX_CHARS,
    DATASET_MAX_MEMBERS, DATASET_NAME_MAX_CHARS, DatasetId, DatasetStatus, ExportSpec, Job, JobId,
    JobParams, ProfileId, RunId, RunStats, RunStatus, TARGET_NAME_MAX_CHARS, TargetId,
    validate_name, validate_text,
};

use crate::compile::{resolved_seed, stored_config};
use crate::issues::IssueChanges;
use crate::{
    App, AppError, AppResult, BuildRecord, ConflictDetails, DatasetRecord, Event,
    ProfileVersionRecord, RunRecord, TargetRecord, Tx,
};

/// 目标解析到的版本：固定的版本，或跟随最新时 profile 的当前版本。
pub(crate) fn resolve_version(
    tx: &mut dyn Tx,
    target: &TargetRecord,
) -> AppResult<(u32, ProfileVersionRecord)> {
    let version = match target.profile_version {
        Some(v) => v,
        None => {
            tx.profile(target.profile)?
                .ok_or_else(|| {
                    AppError::Internal(format!("profile {} is missing", target.profile))
                })?
                .current_version
        }
    };
    let record = tx
        .profile_version(target.profile, version)?
        .ok_or_else(|| {
            AppError::Internal(format!(
                "profile {} has no version {version}",
                target.profile
            ))
        })?;
    Ok((version, record))
}

/// 目标的问题（契约 `Target.problems`）。
pub(crate) fn problems(
    tx: &mut dyn Tx,
    config: &compile::ProfileConfig,
    bindings: &Bindings,
) -> AppResult<Vec<TargetProblem>> {
    // 闭包不能返回错误：先查出全部要检查的对象
    let mut entities = config.rule_entities();
    for (name, d) in &config.params {
        if d.kind == compile::ParamType::Entity
            && let Some(id) = bindings
                .get(name)
                .and_then(|v| descrit_domain::EntityId::parse(v).ok())
        {
            entities.push(id);
        }
    }
    let mut existing = std::collections::BTreeSet::new();
    for e in entities {
        if tx.entity(e)?.is_some() {
            existing.insert(e);
        }
    }
    let vocabulary = match config.render.target_vocabulary {
        Some(v) => tx.reference_vocabulary(v)?.is_some(),
        None => true,
    };
    Ok(compile::target_problems(
        config,
        bindings,
        &mut |e| existing.contains(&e),
        &mut |_| vocabulary,
    ))
}

/// 新建目标（契约 `TargetCreate`）。
#[derive(Clone, Debug)]
pub struct TargetCreate {
    pub name: String,
    pub profile_id: ProfileId,
    pub profile_version: Option<u32>,
    pub bindings: Bindings,
    pub export: ExportSpec,
}

/// 修改目标（契约 `TargetPatch`）：None 表示不修改；`profile_version` 为 `Some(None)` 表示跟随最新。
#[derive(Clone, Debug, Default)]
pub struct TargetPatch {
    pub name: Option<String>,
    pub profile_id: Option<ProfileId>,
    pub profile_version: Option<Option<u32>>,
    pub bindings: Option<Bindings>,
    pub export: Option<ExportSpec>,
}

/// 修改数据集（契约 `DatasetPatch`）。
#[derive(Clone, Debug, Default)]
pub struct DatasetPatch {
    pub name: Option<String>,
    pub description: Option<Option<String>>,
    pub status: Option<DatasetStatus>,
}

/// 新建构建（契约 `BuildCreate`）。
#[derive(Clone, Debug, Default)]
pub struct BuildCreate {
    pub label: Option<String>,
    pub note: Option<String>,
    pub target_ids: Option<Vec<TargetId>>,
    pub force: bool,
}

impl App {
    // ---------- 数据集 ----------

    /// 新建数据集：成员为 `assets` 中 active 的资源（复制一次，之后与来源无关）；超过 200 000 个时 400。
    pub fn create_dataset(
        &self,
        name: &str,
        description: Option<String>,
        assets: &[AssetId],
    ) -> AppResult<DatasetId> {
        let name = validate_name(name, DATASET_NAME_MAX_CHARS, "name")?;
        validate_text(
            description.as_deref(),
            DATASET_DESCRIPTION_MAX_CHARS,
            "description",
        )?;
        let now = self.ports.clock.now();
        let id = DatasetId(self.ports.ids.ulid());
        let mut tx = self.ports.store.begin()?;
        if tx.dataset_named(&name)?.is_some() {
            return Err(AppError::Conflict(format!(
                "dataset name {name} already exists"
            )));
        }
        let active: Vec<AssetId> = tx
            .active_asset_titles(assets)?
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        if active.len() > DATASET_MAX_MEMBERS {
            return Err(AppError::Invalid(format!(
                "a dataset can have at most {DATASET_MAX_MEMBERS} members ({} selected)",
                active.len()
            )));
        }
        tx.insert_dataset(&DatasetRecord {
            id,
            name,
            description,
            status: DatasetStatus::Active,
            next_build_seq: 1,
            created_at: now,
            updated_at: now,
        })?;
        tx.add_dataset_members(id, &active, now)?;
        tx.commit()?;
        self.publish_datasets([id]);
        Ok(id)
    }

    /// 加入成员（只加入 active 的资源），返回新加入的数量；加入后超过 200 000 个时 400，不加入任何资源。
    pub fn add_dataset_members(&self, id: DatasetId, assets: &[AssetId]) -> AppResult<u64> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut d = tx
            .dataset(id)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {id}")))?;
        let active: Vec<AssetId> = tx
            .active_asset_titles(assets)?
            .into_iter()
            .map(|(a, _)| a)
            .collect();
        let added = tx.add_dataset_members(id, &active, now)?;
        let total = tx.dataset_member_count(id)?;
        if total > DATASET_MAX_MEMBERS as u64 {
            return Err(AppError::Invalid(format!(
                "a dataset can have at most {DATASET_MAX_MEMBERS} members ({total} after adding)"
            )));
        }
        if added > 0 {
            d.updated_at = now;
            tx.update_dataset(&d)?;
        }
        tx.commit()?;
        if added > 0 {
            self.publish_datasets([id]);
        }
        Ok(added)
    }

    /// 移除成员，返回实际移除的数量（不是成员的忽略）。
    pub fn remove_dataset_members(&self, id: DatasetId, assets: &[AssetId]) -> AppResult<u64> {
        let mut tx = self.ports.store.begin()?;
        let mut d = tx
            .dataset(id)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {id}")))?;
        let removed = tx.remove_dataset_members(id, assets)?;
        if removed > 0 {
            d.updated_at = self.ports.clock.now();
            tx.update_dataset(&d)?;
        }
        tx.commit()?;
        if removed > 0 {
            self.publish_datasets([id]);
        }
        Ok(removed)
    }

    /// 改名、说明、归档或取消归档。
    pub fn patch_dataset(&self, id: DatasetId, patch: DatasetPatch) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let mut d = tx
            .dataset(id)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {id}")))?;
        if let Some(name) = &patch.name {
            let name = validate_name(name, DATASET_NAME_MAX_CHARS, "name")?;
            if name != d.name && tx.dataset_named(&name)?.is_some() {
                return Err(AppError::Conflict(format!(
                    "dataset name {name} already exists"
                )));
            }
            d.name = name;
        }
        if let Some(description) = patch.description {
            validate_text(
                description.as_deref(),
                DATASET_DESCRIPTION_MAX_CHARS,
                "description",
            )?;
            d.description = description;
        }
        if let Some(status) = patch.status {
            d.status = status;
        }
        d.updated_at = self.ports.clock.now();
        tx.update_dataset(&d)?;
        tx.commit()?;
        self.publish_datasets([id]);
        Ok(())
    }

    /// 删除数据集（连同成员、目标、构建、运行、产物、修补与导出记录）。有进行中的编译或导出任务时 409。
    pub fn delete_dataset(&self, id: DatasetId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        tx.dataset(id)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {id}")))?;
        if tx.dataset_busy(id, None, None)? {
            return Err(AppError::Conflict(format!(
                "dataset {id} has queued or running compile or export jobs"
            )));
        }
        // 目标随数据集删除：它们引用的 profile 的被引用数变化（契约 ProfilesChangedEvent）
        let profiles: Vec<ProfileId> = tx.targets_of(id)?.iter().map(|t| t.profile).collect();
        let subjects = tx.delete_dataset(id)?;
        let issues = self.sync_issues(tx.as_mut(), &IssueChanges::patches(subjects))?;
        tx.commit()?;
        self.publish_datasets([id]);
        self.publish_profiles(profiles);
        if issues.changed {
            self.publish(Event::IssuesChanged);
        }
        Ok(())
    }

    // ---------- 目标 ----------

    fn checked_version(
        tx: &mut dyn Tx,
        profile: ProfileId,
        version: Option<u32>,
    ) -> AppResult<ProfileVersionRecord> {
        let p = tx
            .profile(profile)?
            .ok_or_else(|| AppError::NotFound(format!("profile {profile}")))?;
        let v = version.unwrap_or(p.current_version);
        tx.profile_version(profile, v)?
            .ok_or_else(|| AppError::NotFound(format!("profile {profile} version {v}")))
    }

    /// 新建目标：profile 或版本不存在时 404；绑定按解析到的版本校验（400，details.pointer）；名称已存在时 409。
    pub fn create_target(&self, dataset: DatasetId, req: TargetCreate) -> AppResult<TargetId> {
        let name = validate_name(&req.name, TARGET_NAME_MAX_CHARS, "name")?;
        let export = req.export.normalize()?;
        let now = self.ports.clock.now();
        let id = TargetId(self.ports.ids.ulid());
        let mut tx = self.ports.store.begin()?;
        let mut d = tx
            .dataset(dataset)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {dataset}")))?;
        let version = Self::checked_version(tx.as_mut(), req.profile_id, req.profile_version)?;
        compile::validate_bindings(&stored_config(&version.config_json)?, &req.bindings)?;
        if tx.target_named(dataset, &name)?.is_some() {
            return Err(AppError::Conflict(format!(
                "target name {name} already exists in dataset {dataset}"
            )));
        }
        tx.insert_target(&TargetRecord {
            id,
            dataset,
            name,
            profile: req.profile_id,
            profile_version: req.profile_version,
            bindings: req.bindings,
            export,
            created_at: now,
            updated_at: now,
        })?;
        d.updated_at = now;
        tx.update_dataset(&d)?;
        tx.commit()?;
        self.publish_datasets([dataset]);
        self.publish_profiles([req.profile_id]);
        Ok(id)
    }

    /// 修改目标（规则同新建；绑定整体替换）。只影响以后的构建与预览。
    pub fn patch_target(&self, id: TargetId, patch: TargetPatch) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut t = tx
            .target(id)?
            .ok_or_else(|| AppError::NotFound(format!("target {id}")))?;
        if let Some(name) = &patch.name {
            let name = validate_name(name, TARGET_NAME_MAX_CHARS, "name")?;
            if name != t.name && tx.target_named(t.dataset, &name)?.is_some() {
                return Err(AppError::Conflict(format!(
                    "target name {name} already exists"
                )));
            }
            t.name = name;
        }
        if let Some(export) = patch.export {
            t.export = export.normalize()?;
        }
        let check_bindings = patch.bindings.is_some()
            || patch.profile_id.is_some()
            || patch.profile_version.is_some();
        let before = t.profile;
        if let Some(p) = patch.profile_id {
            t.profile = p;
        }
        if let Some(v) = patch.profile_version {
            t.profile_version = v;
        }
        if let Some(b) = patch.bindings {
            t.bindings = b;
        }
        let version = Self::checked_version(tx.as_mut(), t.profile, t.profile_version)?;
        // 绑定只在请求中给出了（或 profile、版本改变了）时才按格式校验：之前合法的绑定在换版本后的不符记为问题
        if check_bindings {
            compile::validate_bindings(&stored_config(&version.config_json)?, &t.bindings)?;
        }
        t.updated_at = now;
        tx.update_target(&t)?;
        tx.commit()?;
        self.publish_datasets([t.dataset]);
        if t.profile != before {
            self.publish_profiles([before, t.profile]);
        }
        Ok(())
    }

    /// 删除目标（连同运行、产物、修补与导出记录）。有进行中的编译或导出任务时 409。
    pub fn delete_target(&self, id: TargetId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let t = tx
            .target(id)?
            .ok_or_else(|| AppError::NotFound(format!("target {id}")))?;
        if tx.dataset_busy(t.dataset, Some(id), None)? {
            return Err(AppError::Conflict(format!(
                "target {id} has queued or running compile or export jobs"
            )));
        }
        let subjects = tx.delete_target(id)?;
        let issues = self.sync_issues(tx.as_mut(), &IssueChanges::patches(subjects))?;
        tx.commit()?;
        self.publish_datasets([t.dataset]);
        self.publish_profiles([t.profile]);
        if issues.changed {
            self.publish(Event::IssuesChanged);
        }
        Ok(())
    }

    // ---------- 构建 ----------

    /// 为一个目标写 queued 的运行与 compile 任务（同一事务中）。目标有问题时 409（details.problems）。
    fn new_run(
        &self,
        tx: &mut dyn Tx,
        dataset: &DatasetRecord,
        build: &BuildRecord,
        members: u64,
        target: &TargetRecord,
        force: bool,
    ) -> AppResult<(RunId, JobId)> {
        let (version, record) = resolve_version(tx, target)?;
        let config = stored_config(&record.config_json)?;
        let problems = problems(tx, &config, &target.bindings)?;
        if !problems.is_empty() {
            return Err(AppError::ConflictWith {
                message: format!("target {} has problems", target.id),
                details: ConflictDetails::Problems {
                    target: Some(target.id),
                    problems,
                },
            });
        }
        let now = self.ports.clock.now();
        let run_id = RunId(self.ports.ids.ulid());
        let job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::Compile { run_id },
            Some(format!("{} · {}", dataset.name, target.name)),
            now,
        );
        // shuffle 而没有固定种子时取 target_id：同一目标各次构建顺序相同，缓存与修补不因重新构建而失效（§8.1 第 23 条）
        let seed = resolved_seed(&config, || target.id.to_string());
        tx.insert_run(&RunRecord {
            id: run_id,
            build: build.id,
            target: target.id,
            job: Some(job.id),
            snapshot: build.snapshot,
            profile: target.profile,
            profile_version: version,
            bindings: compile::effective_bindings(&config, &target.bindings),
            compiler_version: compile::COMPILER_VERSION.into(),
            resolved_seed: seed,
            force,
            status: RunStatus::Queued,
            stats: RunStats::new(members),
            created_at: now,
            finished_at: None,
        })?;
        tx.insert_job(&job)?;
        Ok((run_id, job.id))
    }

    /// 新建构建（契约 `createBuild`）：冻结快照，为每个目标写运行与 compile 任务。
    pub fn create_build(&self, dataset: DatasetId, req: BuildCreate) -> AppResult<BuildId> {
        validate_text(req.label.as_deref(), BUILD_LABEL_MAX_CHARS, "label")?;
        validate_text(req.note.as_deref(), BUILD_NOTE_MAX_CHARS, "note")?;
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut d = tx
            .dataset(dataset)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {dataset}")))?;
        let all = tx.targets_of(dataset)?;
        let targets: Vec<TargetRecord> = match &req.target_ids {
            None => all,
            Some(ids) => {
                let mut picked = Vec::with_capacity(ids.len());
                for id in ids {
                    let t = all.iter().find(|t| t.id == *id).ok_or_else(|| {
                        AppError::Invalid(format!(
                            "target {id} does not belong to dataset {dataset}"
                        ))
                    })?;
                    picked.push(t.clone());
                }
                picked
            }
        };
        if d.status == DatasetStatus::Archived {
            return Err(AppError::Conflict(format!("dataset {dataset} is archived")));
        }
        if targets.is_empty() {
            return Err(AppError::Conflict(format!(
                "dataset {dataset} has no targets"
            )));
        }
        let (snapshot, members) = tx.freeze_snapshot(dataset, now)?;
        if members == 0 {
            return Err(AppError::Conflict(format!(
                "dataset {dataset} has no active members"
            )));
        }
        let id = BuildId(self.ports.ids.ulid());
        let build = BuildRecord {
            id,
            dataset,
            seq: d.next_build_seq,
            label: req.label,
            note: req.note,
            snapshot,
            created_at: now,
        };
        tx.insert_build(&build)?;
        d.next_build_seq += 1;
        d.updated_at = now;
        tx.update_dataset(&d)?;
        let mut jobs = Vec::new();
        for t in &targets {
            jobs.push(
                self.new_run(tx.as_mut(), &d, &build, members, t, req.force)?
                    .1,
            );
        }
        tx.commit()?;
        for j in jobs {
            self.publish(Event::JobUpdated(j));
        }
        self.publish_datasets([dataset]);
        self.ports.waker.wake();
        Ok(id)
    }

    /// 改标签与备注（`Some(None)` 表示清空）。
    pub fn patch_build(
        &self,
        id: BuildId,
        label: Option<Option<String>>,
        note: Option<Option<String>>,
    ) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let mut b = tx
            .build(id)?
            .ok_or_else(|| AppError::NotFound(format!("build {id}")))?;
        if let Some(label) = label {
            validate_text(label.as_deref(), BUILD_LABEL_MAX_CHARS, "label")?;
            b.label = label;
        }
        if let Some(note) = note {
            validate_text(note.as_deref(), BUILD_NOTE_MAX_CHARS, "note")?;
            b.note = note;
        }
        tx.update_build(&b)?;
        tx.commit()?;
        self.publish_datasets([b.dataset]);
        for e in Event::builds_changed(b.dataset, [id]) {
            self.publish(e);
        }
        Ok(())
    }

    /// 删除构建（连同快照、运行、产物与导出记录；修补保留）。有进行中的编译或导出任务时 409。
    pub fn delete_build(&self, id: BuildId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let b = tx
            .build(id)?
            .ok_or_else(|| AppError::NotFound(format!("build {id}")))?;
        if tx.dataset_busy(b.dataset, None, Some(id))? {
            return Err(AppError::Conflict(format!(
                "build {id} has queued or running compile or export jobs"
            )));
        }
        let subjects = tx.delete_build(id)?;
        // 最近一次编译了该资源的运行可能变化：修补的 stale 重新判断
        for (target, asset) in &subjects {
            crate::compile::refresh_stale(tx.as_mut(), *target, asset)?;
        }
        let issues = self.sync_issues(tx.as_mut(), &IssueChanges::patches(subjects))?;
        tx.commit()?;
        self.publish_datasets([b.dataset]);
        if issues.changed {
            self.publish(Event::IssuesChanged);
        }
        Ok(())
    }

    /// 为已有构建补编译一个目标（契约 `createCompileRun`）：已有该目标的运行时 409。
    pub fn create_compile_run(
        &self,
        build: BuildId,
        target: TargetId,
        force: bool,
    ) -> AppResult<RunId> {
        let mut tx = self.ports.store.begin()?;
        let b = tx
            .build(build)?
            .ok_or_else(|| AppError::NotFound(format!("build {build}")))?;
        let t = tx
            .target(target)?
            .filter(|t| t.dataset == b.dataset)
            .ok_or_else(|| {
                AppError::Invalid(format!(
                    "target {target} does not belong to the dataset of build {build}"
                ))
            })?;
        let d = tx
            .dataset(b.dataset)?
            .ok_or_else(|| AppError::Internal(format!("dataset {} is missing", b.dataset)))?;
        if d.status == DatasetStatus::Archived {
            return Err(AppError::Conflict(format!("dataset {} is archived", d.id)));
        }
        if tx.runs_of_build(build)?.iter().any(|r| r.target == target) {
            return Err(AppError::Conflict(format!(
                "build {build} already has a run for target {target}; create a new build to recompile"
            )));
        }
        let members = tx
            .runs_of_build(build)?
            .first()
            .map(|r| r.stats.members)
            .map_or_else(
                || tx.snapshot_titles(b.snapshot).map(|e| e.len() as u64),
                Ok,
            )?;
        let (run, job) = self.new_run(tx.as_mut(), &d, &b, members, &t, force)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(job));
        self.publish_datasets([b.dataset]);
        for e in Event::builds_changed(b.dataset, [build]) {
            self.publish(e);
        }
        self.ports.waker.wake();
        Ok(run)
    }

    pub(crate) fn publish_datasets(&self, ids: impl IntoIterator<Item = DatasetId>) {
        for e in Event::datasets_changed(ids) {
            self.publish(e);
        }
    }

    /// 目标新建、删除或改为其它 profile 时：涉及的 profile 的被引用数变化。
    fn publish_profiles(&self, ids: impl IntoIterator<Item = ProfileId>) {
        for e in Event::profiles_changed(ids) {
            self.publish(e);
        }
    }
}
