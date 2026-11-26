//! 导出（契约 `/api/runs/{run_id}/exports`、`/api/runs/{run_id}/export.zip`；plans/M3-datasets.md §3.4.10）。
//!
//! 布局是 domain 的纯函数（`descrit_domain::item_files`、`jsonl_line`），写到哪里由 `ExportSinks` 端口决定：
//! - 服务器目录：以 export 任务执行，每个产物一项（jsonl 另有最后的 metadata.jsonl 一项）。目录只能在导出根目录
//!   之内、不存在或为空；每个文件先写临时名再重命名，续跑时覆盖未完成的文件；
//! - zip：同一布局逐个文件写进 zip 流（不在服务器上落盘、不产生导出记录）。
//!
//! 永远不给出不完整而看似正常的结果（§8.1 第 24 条）：资源已被清除的跳过；生成途中运行被删除、或未清除的资源的
//! 文件读不到时，zip 流中止（响应体在写完之前关闭），导出任务中为失败项。
//!
//! 只导出 ok 与 patched 的产物，按快照顺序；资源已被清除的跳过；图片原样复制，不用硬链接（I5）。

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use descrit_domain::{
    AssetId, CaptionExtension, CaptionForm, ErrorCode, ExportFile, ExportId, ExportItem,
    ExportSpec, ItemOutcome, ItemResult, JSONL_FILE, Job, JobError, JobId, JobItem, JobParams,
    RunId, RunStatus, is_temp_file_of, item_files, jsonl_line, path_within, paths_overlap,
    zip_file_name,
};

use crate::{
    App, AppError, AppResult, ConflictDetails, DirState, Event, ExportCandidate, ExportRecord,
    ExportSink, Step, StepReport,
};

/// 导出任务每步处理的项数。
const STEP_ITEMS: usize = 100;
/// 读取候选时每页的数量。
const PAGE: usize = 1000;

/// zip 下载的参数（契约 `downloadExportZip` 的查询参数）：都不给时取目标上的设置；给出 exporter 时导出参数全部由
/// 这里给出，未给出的取该导出器的默认值（与目标上的设置无关）；只给其它参数而不给 exporter 时 400。
#[derive(Clone, Debug, Default)]
pub struct ZipParams {
    pub exporter: Option<String>,
    pub subdir: Option<String>,
    pub caption_extension: Option<CaptionExtension>,
    pub include_images: Option<bool>,
}

/// 准备好的 zip 下载。
#[derive(Clone, Debug)]
pub struct ZipPlan {
    pub run: RunId,
    pub spec: ExportSpec,
    /// `Content-Disposition` 中的文件名
    pub file_name: String,
}

/// 写出一个产物的文件。
fn write_item(
    sink: &mut dyn ExportSink,
    cas: &dyn crate::Cas,
    spec: &ExportSpec,
    c: &ExportCandidate,
) -> io::Result<()> {
    let media = c
        .media
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "asset was purged"))?;
    let item = ExportItem {
        asset_id: &c.asset_id,
        media,
        text: &c.text,
        form: CaptionForm::Text,
    };
    for f in item_files(spec, &item) {
        match f {
            ExportFile::Image { path, asset_id } => {
                let (mut reader, len) = cas.open(&asset_id)?;
                sink.put(&path, len, &mut reader)?;
            }
            ExportFile::Text { path, body } => {
                sink.put(&path, body.len() as u64, &mut body.as_bytes())?;
            }
        }
    }
    Ok(())
}

/// 与 queued / running 的导出路径相同、互为上下级时 409（details.export_id，§8.1 第 25 条）。`except` 为要重试的
/// 导出自己。
pub(crate) fn overlapping_export(
    tx: &mut dyn crate::Tx,
    path: &str,
    except: Option<ExportId>,
) -> AppResult<()> {
    match tx
        .active_exports()?
        .into_iter()
        .find(|(id, p)| Some(*id) != except && paths_overlap(p, path, cfg!(windows)))
    {
        Some((other, other_path)) => Err(AppError::ConflictWith {
            message: format!("export {other} into {other_path} is queued or running"),
            details: ConflictDetails::Export(other),
        }),
        None => Ok(()),
    }
}

/// 一次导出会写出的全部文件（相对路径，排序；任务开始与重试时检查目录用）。
fn expected_files(spec: &ExportSpec, candidates: &[ExportCandidate]) -> Vec<String> {
    let mut expected: Vec<String> = candidates
        .iter()
        .filter(|c| !c.purged)
        .filter_map(|c| {
            c.media.map(|media| {
                item_files(
                    spec,
                    &ExportItem {
                        asset_id: &c.asset_id,
                        media,
                        text: &c.text,
                        form: CaptionForm::Text,
                    },
                )
            })
        })
        .flatten()
        .map(|f| f.path().to_string())
        .collect();
    expected.push(JSONL_FILE.to_string());
    expected.sort();
    expected
}

/// 这些产物的 `metadata.jsonl` 各行（已清除的不列出）。
fn jsonl_body<'a>(candidates: impl IntoIterator<Item = &'a ExportCandidate>) -> String {
    candidates
        .into_iter()
        .filter_map(|c| {
            c.media.filter(|_| !c.purged).map(|media| {
                jsonl_line(&ExportItem {
                    asset_id: &c.asset_id,
                    media,
                    text: &c.text,
                    form: CaptionForm::Text,
                })
            })
        })
        .collect()
}

impl App {
    /// 资源现在是否已被清除（资源行已删除）。
    fn purged_now(&self, asset: &AssetId) -> AppResult<bool> {
        let mut tx = self.ports.store.begin()?;
        Ok(tx.asset_status(asset)?.is_none())
    }

    /// 重试被取消或失败的导出任务之前（N1）：与 queued / running 的导出路径相同或互为上下级时 409（details.export_id）；
    /// 目录中只能有本次导出写入的文件与它的临时文件（否则 409）。导出记录不存在时不检查（重试本身返回 409）。
    pub(crate) fn check_export_retry(&self, export_id: ExportId) -> AppResult<()> {
        let record = {
            let mut tx = self.ports.store.begin()?;
            let Some(record) = tx.export(export_id)? else {
                return Ok(());
            };
            overlapping_export(tx.as_mut(), &record.path, Some(export_id))?;
            record
        };
        let candidates = self.all_candidates(record.run)?;
        self.check_export_dir(&record, Some(&expected_files(&record.spec, &candidates)))
    }

    /// 导出任务结束（完成、失败或取消）时：删除本次导出留下的临时文件。
    pub(crate) fn remove_export_temps(&self, export_id: ExportId) {
        let record = match self
            .ports
            .store
            .begin()
            .and_then(|mut tx| tx.export(export_id))
        {
            Ok(Some(r)) => r,
            Ok(None) => return,
            Err(e) => {
                tracing::warn!(error = %e, %export_id, "cannot read the export record");
                return;
            }
        };
        if let Err(e) = self
            .ports
            .exports
            .remove_temps(Path::new(&record.path), &export_id.to_string())
        {
            tracing::warn!(error = %e, %export_id, "failed to remove temporary export files");
        }
    }

    /// 运行中全部要导出的产物（分页读取）。
    fn all_candidates(&self, run: RunId) -> AppResult<Vec<ExportCandidate>> {
        let mut out = Vec::new();
        let mut after = None;
        loop {
            let mut tx = self.ports.store.begin()?;
            let page = tx.export_candidates(run, after, PAGE)?;
            drop(tx);
            let done = page.len() < PAGE;
            after = page.last().map(|c| c.seq);
            out.extend(page);
            if done {
                return Ok(out);
            }
        }
    }

    /// 路径（按词法或解析后）是否在某个导出根目录之内。
    fn within_roots(&self, path: &str) -> bool {
        self.export_roots
            .iter()
            .any(|r| path_within(&r.path.to_string_lossy(), path, cfg!(windows)))
    }

    /// 导出路径（契约 `ExportCreate.path`）：绝对路径（400）；先按词法、再解析符号链接后判断在某个导出根目录之内
    /// （可以是根目录本身），否则 403，且不读根目录之外的文件系统、不返回它的任何信息（评审第 2 条）；在根目录
    /// 之内：不是目录或不为空 409，无法检查 400（不会是 500）。不存在时连同中间目录创建。返回解析后的绝对路径与
    /// 是否由本次创建。
    fn prepare_export_dir(&self, raw: &str) -> AppResult<(PathBuf, bool)> {
        let (real, state) = self.resolve_export_dir(raw)?;
        // 与进行中的导出路径相同、互为上下级：先于目录本身的检查（上级目录因下级导出不为空时也给出 export_id）
        {
            let mut tx = self.ports.store.begin()?;
            overlapping_export(tx.as_mut(), &real.to_string_lossy(), None)?;
        }
        match state {
            DirState::Missing => {
                self.ports.exports.create_dir(&real).map_err(|e| {
                    AppError::Invalid(format!("{raw} cannot be created ({})", e.kind()))
                })?;
                Ok((real, true))
            }
            DirState::Empty => Ok((real, false)),
            DirState::NotEmpty => Err(AppError::Conflict(format!(
                "{raw} is not empty; existing files are never overwritten"
            ))),
            DirState::NotDirectory => Err(AppError::Conflict(format!(
                "{raw} exists and is not a directory"
            ))),
        }
    }

    /// 解析导出路径（见 [`Self::prepare_export_dir`]）：返回解析后的绝对路径与它的现状。
    fn resolve_export_dir(&self, raw: &str) -> AppResult<(PathBuf, DirState)> {
        if raw.contains('\0') {
            return Err(AppError::Invalid("path must not contain NUL".into()));
        }
        let path = Path::new(raw);
        if !self.ports.files.is_absolute(path) {
            return Err(AppError::Invalid(format!("path must be absolute: {raw}")));
        }
        if !self.within_roots(raw) {
            return Err(AppError::PathNotAllowed(raw.to_string()));
        }
        let (real, state) = self.ports.exports.inspect(path).map_err(|e| {
            AppError::Invalid(format!(
                "{raw} cannot be used as an export directory ({})",
                e.kind()
            ))
        })?;
        if !self.within_roots(&real.to_string_lossy()) {
            return Err(AppError::PathNotAllowed(raw.to_string()));
        }
        Ok((real, state))
    }

    /// 导出目录仍在导出根目录之内、且就是记录中的路径（之后的步骤再检查一次：目录或它的上级可能被换成指向别处的
    /// 符号链接，评审第 11 条）。`first` 时（任务开始执行）目录必须不存在、为空，或只有本次导出写入的文件（§8.1
    /// 第 25 条）。
    fn check_export_dir(
        &self,
        record: &ExportRecord,
        expected: Option<&[String]>,
    ) -> AppResult<()> {
        let path = Path::new(&record.path);
        let (real, state) = self.ports.exports.inspect(path).map_err(|e| {
            AppError::Conflict(format!(
                "export directory {} cannot be inspected ({})",
                record.path,
                e.kind()
            ))
        })?;
        if real != path || !self.within_roots(&real.to_string_lossy()) {
            return Err(AppError::PathNotAllowed(format!(
                "export directory {} is no longer inside an export root",
                record.path
            )));
        }
        match state {
            DirState::NotDirectory => Err(AppError::Conflict(format!(
                "export directory {} is not a directory",
                record.path
            ))),
            DirState::Missing | DirState::Empty => Ok(()),
            DirState::NotEmpty => {
                let Some(expected) = expected else {
                    return Ok(());
                };
                let tag = record.id.to_string();
                let foreign = self
                    .ports
                    .exports
                    .files(path)?
                    .into_iter()
                    .find(|f| !is_temp_file_of(f, &tag) && expected.binary_search(f).is_err());
                match foreign {
                    None => Ok(()),
                    Some(f) => Err(AppError::Conflict(format!(
                        "export directory {} contains {f}, which this export did not write",
                        record.path
                    ))),
                }
            }
        }
    }

    /// 导出到服务器目录（契约 `createExport`）：创建导出记录与 export 任务。
    pub fn create_export(
        &self,
        run_id: RunId,
        spec: Option<ExportSpec>,
        path: &str,
    ) -> AppResult<ExportId> {
        let (run, target) = {
            let mut tx = self.ports.store.begin()?;
            let run = tx
                .run(run_id)?
                .ok_or_else(|| AppError::NotFound(format!("run {run_id}")))?;
            let target = tx
                .target(run.target)?
                .ok_or_else(|| AppError::Internal(format!("target {} is missing", run.target)))?;
            (run, target)
        };
        let spec = spec.unwrap_or_else(|| target.export.clone()).normalize()?;
        if run.status != RunStatus::Done {
            return Err(AppError::Conflict(format!(
                "run {run_id} is {}; only finished runs can be exported",
                run.status.as_str()
            )));
        }
        let (real, created) = self.prepare_export_dir(path)?;
        let result = self.insert_export(run_id, &target, spec, &real);
        if result.is_err() && created {
            // 本次创建的目录（仍为空时）随失败的请求删除（评审第 11 条）
            if let Err(e) = self.ports.exports.remove_empty_dir(&real) {
                tracing::warn!(error = %e, path = %real.display(), "failed to remove the export directory");
            }
        }
        result
    }

    /// 写导出记录与 export 任务。运行在同一事务中再读一次（并发删除构建、目标或数据集时 404，而不是外键失败）；
    /// 与 queued / running 的导出路径相同、互为上下级时 409（details.export_id，§8.1 第 25 条）。
    fn insert_export(
        &self,
        run_id: RunId,
        target: &crate::TargetRecord,
        spec: ExportSpec,
        real: &Path,
    ) -> AppResult<ExportId> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let run = tx
            .run(run_id)?
            .ok_or_else(|| AppError::NotFound(format!("run {run_id}")))?;
        if run.status != RunStatus::Done {
            return Err(AppError::Conflict(format!(
                "run {run_id} is {}; only finished runs can be exported",
                run.status.as_str()
            )));
        }
        let path = real.to_string_lossy().into_owned();
        overlapping_export(tx.as_mut(), &path, None)?;
        let dataset = tx
            .dataset(target.dataset)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {}", target.dataset)))?;
        let id = ExportId(self.ports.ids.ulid());
        let job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::Export { export_id: id },
            Some(format!("{} · {}", dataset.name, target.name)),
            now,
        );
        tx.insert_export(&ExportRecord {
            id,
            run: run_id,
            target: target.id,
            dataset: target.dataset,
            job: Some(job.id),
            spec,
            path,
            status: RunStatus::Queued,
            exported: 0,
            skipped: 0,
            created_at: now,
            finished_at: None,
        })?;
        tx.insert_job(&job)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(job.id));
        self.publish_datasets([target.dataset]);
        self.ports.waker.wake();
        Ok(id)
    }

    /// 导出任务的任务项：每个要导出的产物一项（key 为 asset_id），jsonl 另有最后的 metadata.jsonl。
    pub(crate) fn plan_export_items(&self, export_id: ExportId) -> AppResult<Vec<JobItem>> {
        let record = {
            let mut tx = self.ports.store.begin()?;
            tx.export(export_id)?
                .ok_or_else(|| AppError::NotFound(format!("export {export_id}")))?
        };
        let candidates = self.all_candidates(record.run)?;
        // 任务开始执行时再检查目录：不存在、为空，或只有本次导出写入的文件（§8.1 第 25 条）
        self.check_export_dir(&record, Some(&expected_files(&record.spec, &candidates)))?;
        let mut items: Vec<JobItem> = candidates
            .into_iter()
            .map(|c| JobItem {
                key: c.asset_id.to_string(),
                label: c.title,
            })
            .collect();
        if matches!(record.spec, ExportSpec::Jsonl { .. }) {
            items.push(JobItem {
                key: JSONL_FILE.into(),
                label: JSONL_FILE.into(),
            });
        }
        Ok(items)
    }

    /// 导出任务的一步：至多 `STEP_ITEMS` 项。先读出要写的产物，写文件（事务之外），再记录结果。
    pub(crate) fn export_job_step(&self, job_id: JobId, export_id: ExportId) -> AppResult<Step> {
        let (record, items, candidates) = {
            let mut tx = self.ports.store.begin()?;
            let record = tx
                .export(export_id)?
                .ok_or_else(|| AppError::Internal(format!("export {export_id} is missing")))?;
            let run = tx
                .run(record.run)?
                .ok_or_else(|| AppError::Internal(format!("run {} is missing", record.run)))?;
            let items = tx.next_pending_items(job_id, STEP_ITEMS)?;
            let mut candidates = Vec::with_capacity(items.len());
            for item in &items {
                if item.key == JSONL_FILE {
                    candidates.push(None);
                    continue;
                }
                let asset = descrit_domain::AssetId::parse(&item.key)
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                let c = match tx.snapshot_entry(run.snapshot, &asset)? {
                    Some(e) => tx
                        .export_candidates(record.run, e.seq.checked_sub(1), 1)?
                        .into_iter()
                        .find(|c| c.asset_id == asset),
                    None => None,
                };
                candidates.push(c);
            }
            // 导出记录的状态在任务被取到时变为 running（sync_job_subject）
            (record, items, candidates)
        };
        self.check_export_dir(&record, None)?;
        let tag = record.id.to_string();
        let mut sink = self.ports.exports.dir(Path::new(&record.path), &tag)?;
        let mut results: Vec<ItemResult> = Vec::with_capacity(items.len());
        for (item, c) in items.iter().zip(&candidates) {
            let result = if item.key == JSONL_FILE {
                // 只列出已导出的产物（失败与跳过的不列出，评审第 10 条）：之前各步已记录的与这一步中写好的
                let mut exported = {
                    let mut tx = self.ports.store.begin()?;
                    tx.done_item_assets(job_id)?
                };
                for r in &results {
                    if let ItemResult::Done {
                        outcome: ItemOutcome::Exported,
                        asset_id: Some(a),
                    } = r
                    {
                        exported.insert(a.clone());
                    }
                }
                let all = self.all_candidates(record.run)?;
                let body = jsonl_body(all.iter().filter(|c| exported.contains(&c.asset_id)));
                match sink.put(JSONL_FILE, body.len() as u64, &mut body.as_bytes()) {
                    Ok(()) => ItemResult::Done {
                        outcome: ItemOutcome::ExportMetadata,
                        asset_id: None,
                    },
                    Err(e) => ItemResult::Failed(JobError::new(ErrorCode::Internal, e.to_string())),
                }
            } else {
                match c {
                    Some(c) if !c.purged => {
                        match write_item(sink.as_mut(), self.ports.cas.as_ref(), &record.spec, c) {
                            Ok(()) => ItemResult::Done {
                                outcome: ItemOutcome::Exported,
                                asset_id: Some(c.asset_id.clone()),
                            },
                            // 读文件时刚好被清除：照常跳过
                            Err(e)
                                if e.kind() == io::ErrorKind::NotFound
                                    && self.purged_now(&c.asset_id)? =>
                            {
                                ItemResult::Done {
                                    outcome: ItemOutcome::ExportSkipped,
                                    asset_id: None,
                                }
                            }
                            // 未清除的资源的文件读不到（或写不进）：失败项，不给出看似完整的导出（§8.1 第 24 条）
                            Err(e) => ItemResult::Failed(JobError::new(
                                ErrorCode::Internal,
                                format!("{}: {e}", c.asset_id),
                            )),
                        }
                    }
                    // 资源已被清除（或产物已不存在）：跳过
                    _ => ItemResult::Done {
                        outcome: ItemOutcome::ExportSkipped,
                        asset_id: None,
                    },
                }
            };
            results.push(result);
        }
        sink.finish()?;
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        let mut record = tx
            .export(export_id)?
            .ok_or_else(|| AppError::Internal(format!("export {export_id} is missing")))?;
        for (item, result) in items.iter().zip(&results) {
            tx.set_item_result(job_id, &item.key, result)?;
            job.record(result);
        }
        record.exported = job.export.exported;
        record.skipped = job.export.skipped;
        tx.update_export(&record)?;
        tx.update_job(&job)?;
        tx.commit()?;
        // 导出的进度只经任务事件（job.updated）推送；导出记录的状态改变由 sync_job_subject 推送 datasets.changed
        Ok(Step::Continue(StepReport::default()))
    }

    /// 准备 zip 下载（契约 `downloadExportZip`）：运行不存在 404，不是 done 409，参数不合法 400。
    pub fn prepare_export_zip(&self, run_id: RunId, params: ZipParams) -> AppResult<ZipPlan> {
        let mut tx = self.ports.store.begin()?;
        let run = tx
            .run(run_id)?
            .ok_or_else(|| AppError::NotFound(format!("run {run_id}")))?;
        let target = tx
            .target(run.target)?
            .ok_or_else(|| AppError::Internal(format!("target {} is missing", run.target)))?;
        let build = tx
            .build(run.build)?
            .ok_or_else(|| AppError::Internal(format!("build {} is missing", run.build)))?;
        let dataset = tx
            .dataset(build.dataset)?
            .ok_or_else(|| AppError::Internal(format!("dataset {} is missing", build.dataset)))?;
        drop(tx);
        let Some(exporter) = &params.exporter else {
            if params.subdir.is_some()
                || params.caption_extension.is_some()
                || params.include_images.is_some()
            {
                return Err(AppError::Invalid(
                    "export parameters require exporter (without any, the target's settings are used)".into(),
                ));
            }
            return Self::zip_plan(
                run,
                target.export.clone(),
                &dataset.name,
                build.seq,
                &target.name,
            );
        };
        let mut spec = ExportSpec::default_for(exporter)
            .ok_or_else(|| AppError::Invalid(format!("unsupported exporter {exporter}")))?;
        match &mut spec {
            ExportSpec::Folder {
                subdir,
                caption_extension,
                include_images,
            } => {
                if let Some(s) = &params.subdir {
                    *subdir = Some(s.clone());
                }
                if let Some(c) = params.caption_extension {
                    *caption_extension = c;
                }
                if let Some(i) = params.include_images {
                    *include_images = i;
                }
            }
            ExportSpec::Jsonl { include_images } => {
                if params.subdir.is_some() || params.caption_extension.is_some() {
                    return Err(AppError::Invalid(
                        "subdir and caption_extension only apply to builtin:folder".into(),
                    ));
                }
                if let Some(i) = params.include_images {
                    *include_images = i;
                }
            }
        }
        Self::zip_plan(run, spec, &dataset.name, build.seq, &target.name)
    }

    fn zip_plan(
        run: crate::RunRecord,
        spec: ExportSpec,
        dataset: &str,
        seq: u64,
        target: &str,
    ) -> AppResult<ZipPlan> {
        let spec = spec.normalize()?;
        if run.status != RunStatus::Done {
            return Err(AppError::Conflict(format!(
                "run {} is {}; only finished runs can be exported",
                run.id,
                run.status.as_str()
            )));
        }
        Ok(ZipPlan {
            run: run.id,
            spec,
            file_name: zip_file_name(dataset, seq, target),
        })
    }

    /// 把导出写成 zip 流（同步；调用方把 `out` 接到响应体）。读不到文件（已被清除）的资源跳过。
    pub fn write_export_zip(&self, plan: &ZipPlan, out: Box<dyn Write + Send>) -> AppResult<()> {
        let mut sink = self.ports.exports.zip(out);
        let mut lines = String::new();
        let mut after = None;
        loop {
            let page = {
                let mut tx = self.ports.store.begin()?;
                // 生成途中运行被删除（删除了构建、目标或数据集）：中止，不给出看似完整的压缩包（评审第 2 条）
                if tx.run(plan.run)?.is_none() {
                    return Err(AppError::Conflict(format!(
                        "run {} was deleted while the zip was being written",
                        plan.run
                    )));
                }
                tx.export_candidates(plan.run, after, PAGE)?
            };
            let done = page.len() < PAGE;
            after = page.last().map(|c| c.seq);
            for c in page.iter().filter(|c| !c.purged) {
                match write_item(sink.as_mut(), self.ports.cas.as_ref(), &plan.spec, c) {
                    Ok(()) => {}
                    // 清空回收站与 zip 下载不互斥：刚好被清除的资源跳过
                    Err(e)
                        if e.kind() == io::ErrorKind::NotFound
                            && self.purged_now(&c.asset_id)? =>
                    {
                        continue;
                    }
                    // 未清除的资源的文件读不到：中止（§8.1 第 24 条）
                    Err(e) => return Err(AppError::Io(e)),
                }
                if matches!(plan.spec, ExportSpec::Jsonl { .. }) {
                    lines.push_str(&jsonl_body([c]));
                }
            }
            if done {
                break;
            }
        }
        if matches!(plan.spec, ExportSpec::Jsonl { .. }) {
            sink.put(JSONL_FILE, lines.len() as u64, &mut lines.as_bytes())?;
        }
        sink.finish()?;
        Ok(())
    }
}
