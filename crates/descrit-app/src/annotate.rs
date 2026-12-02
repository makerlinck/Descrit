//! 标注任务（annotate）：提交、逐项推理并在一个事务里写入自动填充或
//! 待审提议。推理当前项时，另一个线程解码与预处理下一项（流水线）。模型标签表不导入资源库词表：它登记为
//! 参考词库（`references`），提供方输出按名称解析。

use std::collections::HashSet;
use std::sync::Arc;
use std::thread::JoinHandle;

use descrit_domain::{
    AnnotateCounts, AnnotateRun, AssetId, AssetStatus, CommitKind, EntryResolution, ErrorCode,
    ItemOutcome, ItemResult, Job, JobError, JobId, JobItem, JobParams, JobStatus, MAX_TAGS,
    MediaType, PROVIDER_WD14, Proposal, ProposalEntry, ProposalId, ProposalKind, ProposalStatus,
    RatingScores, ResourceClass, auto_fill_allowed, drop_rejected, rating_entry, round_confidence,
    same_open_keys, tag_entries, valid_model_id,
};
use serde_json::json;

use crate::baseline::{BaselineCommitter, canonical_json, load_content, sha256_hex};
use crate::issues::IssueChanges;
use crate::vocabulary::Resolver;
use crate::{
    App, AppError, AppResult, Event, MediaErrorKind, ModelError, PreparedInput, Step, StepReport,
    TagCategory, TagTable, TaggerOutput, TaggerSession, Tx, read_autofill,
};

/// 一个提供方的运行（契约 `Wd14Run`）；阈值与类型省略时取模型的默认值与 [tags, rating]。
#[derive(Clone, Debug, PartialEq)]
pub struct RunRequest {
    pub provider: String,
    pub model_id: String,
    pub kinds: Option<Vec<ProposalKind>>,
    pub general_threshold: Option<f64>,
    pub character_threshold: Option<f64>,
}

/// 对一组资源运行标注（资源由调用方从 Selection 展开）。
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotateRequest {
    pub assets: Vec<AssetId>,
    pub runs: Vec<RunRequest>,
}

const MAX_RUNS: usize = 4;

type Inputs = Vec<Result<PreparedInput, JobError>>;

/// 流水线中预先解码与预处理的下一项。
pub(crate) struct Prefetch {
    job: JobId,
    key: String,
    handle: JoinHandle<Inputs>,
}

fn invalid_at(path: String, message: impl Into<String>) -> AppError {
    AppError::InvalidAt {
        path,
        message: message.into(),
    }
}

fn threshold(value: Option<f64>, default: f64, path: String) -> AppResult<f64> {
    match value {
        None => Ok(default),
        Some(t) if t.is_finite() && t > 0.0 && t < 1.0 => Ok(t),
        Some(_) => Err(invalid_at(path, "threshold must be in (0, 1)")),
    }
}

fn not_found_item(asset: &AssetId) -> ItemResult {
    ItemResult::Failed(JobError::new(
        ErrorCode::NotFound,
        format!("asset {asset} no longer exists or is in the trash"),
    ))
}

/// 解码一次，再按每个会话预处理。解码失败（只取决于内容）对每个会话都是同一个错误。
fn prepare_inputs(
    decoder: &dyn crate::ImageDecoder,
    path: &std::path::Path,
    media: MediaType,
    sessions: &[Arc<dyn TaggerSession>],
) -> Inputs {
    let image = match decoder.decode(path, media) {
        Ok(img) => img,
        Err(e) => {
            let error = match e.kind {
                MediaErrorKind::TooLarge => {
                    JobError::new(ErrorCode::MediaTooLarge, format!("image is too large: {e}"))
                }
                MediaErrorKind::Unreadable => JobError::new(
                    ErrorCode::UnsupportedMedia,
                    format!("cannot decode image: {e}"),
                ),
            };
            return sessions.iter().map(|_| Err(error.clone())).collect();
        }
    };
    sessions
        .iter()
        .map(|s| {
            s.prepare(&image)
                .map_err(|e| JobError::new(ErrorCode::Internal, e.to_string()))
        })
        .collect()
}

/// 提供方给出的一个标签（已清理、已按阈值取舍、已按名称解析为资源库词条名或保持原名）。
struct ProviderTag {
    name: String,
    /// 提供方给出的原名（payload 中记录）
    raw: String,
    category: TagCategory,
    confidence: f64,
}

/// 一个运行的推理结果整理为自动填充与提议所需的数据。
struct RunOutput {
    /// character（置信度降序）在前、general（置信度降序）在后；同名只保留第一次出现
    tags: Vec<ProviderTag>,
    rating: RatingScores,
    version: String,
}

fn collect_tags(
    tx: &mut dyn Tx,
    run: &AnnotateRun,
    table: &TagTable,
    output: &TaggerOutput,
    resolver: &Resolver,
) -> AppResult<Vec<ProviderTag>> {
    let mut tags: Vec<ProviderTag> = Vec::new();
    for (tag, score) in table.tags.iter().zip(&output.scores) {
        let score = f64::from(*score);
        let threshold = match tag.category {
            TagCategory::General => run.general_threshold,
            TagCategory::Character => run.character_threshold,
        };
        if score >= threshold {
            tags.push(ProviderTag {
                name: tag.name.clone(),
                raw: tag.name.clone(),
                category: tag.category,
                confidence: round_confidence(score),
            });
        }
    }
    let rank = |c: TagCategory| match c {
        TagCategory::Character => 0,
        TagCategory::General => 1,
    };
    tags.sort_by(|a, b| {
        rank(a.category)
            .cmp(&rank(b.category))
            .then_with(|| b.confidence.total_cmp(&a.confidence))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(tags.len());
    for mut t in tags {
        // 名称解析（提供方输出）：资源库词条名、别名、该模型参考词库中等价的参考词条、弃用的替代；
        // 都不是时保持提供方原名（只有被自动填充时才新建词条）
        if let Some((term, _)) = resolver.existing(tx, &t.name)? {
            t.name = term.name;
        }
        if seen.insert(t.name.clone()) {
            out.push(t);
        }
    }
    Ok(most_confident(out, MAX_TAGS))
}

/// 至多 `max` 个标签：超出时保留置信度最高的（同分时保留排在前面的），顺序不变。自动填充的内容、提议的
/// 条目与 payload 都由它限定（阈值很低时高于阈值的标签可以有上万个，而基准至多 MAX_TAGS 个）。
fn most_confident(tags: Vec<ProviderTag>, max: usize) -> Vec<ProviderTag> {
    if tags.len() <= max {
        return tags;
    }
    let mut order: Vec<usize> = (0..tags.len()).collect();
    order.sort_by(|&a, &b| {
        tags[b]
            .confidence
            .total_cmp(&tags[a].confidence)
            .then(a.cmp(&b))
    });
    let keep: HashSet<usize> = order[..max].iter().copied().collect();
    tags.into_iter()
        .enumerate()
        .filter(|(i, _)| keep.contains(i))
        .map(|(_, t)| t)
        .collect()
}

/// 规范化参数 JSON 的 sha256：tags 取决于两个阈值；rating 不取决于任何参数。
fn params_hash(run: &AnnotateRun, kind: ProposalKind) -> String {
    let params = match kind {
        ProposalKind::Tags => json!({
            "general_threshold": run.general_threshold,
            "character_threshold": run.character_threshold,
        }),
        _ => json!({}),
    };
    sha256_hex(canonical_json(&params).as_bytes())
}

fn payload(out: &RunOutput, kind: ProposalKind) -> String {
    let value = match kind {
        ProposalKind::Tags => json!({
            "tags": out.tags.iter().map(|t| json!({
                "name": t.raw,
                "category": t.category.as_str(),
                "confidence": t.confidence,
            })).collect::<Vec<_>>(),
        }),
        _ => json!({ "scores": out.rating.rounded() }),
    };
    canonical_json(&value)
}

impl App {
    /// 提交标注任务：校验 runs 与模型可用性，展开为 active 资源的任务项（每个资源一项，标签为标题）。
    /// 没有资源时任务立即 done（total 0）。
    pub fn annotate(&self, req: AnnotateRequest) -> AppResult<JobId> {
        if req.runs.is_empty() || req.runs.len() > MAX_RUNS {
            return Err(AppError::Invalid(format!(
                "runs must have 1..={MAX_RUNS} items"
            )));
        }
        let registry = self.ports.models.registry();
        let mut providers = HashSet::new();
        let mut runs = Vec::with_capacity(req.runs.len());
        for (i, r) in req.runs.iter().enumerate() {
            let at = |field: &str| format!("runs[{i}].{field}");
            if r.provider != PROVIDER_WD14 {
                return Err(invalid_at(
                    at("provider"),
                    format!("unknown provider {}", r.provider),
                ));
            }
            if !providers.insert(r.provider.as_str()) {
                return Err(invalid_at(
                    at("provider"),
                    format!("duplicate provider {}", r.provider),
                ));
            }
            if !valid_model_id(&r.model_id) {
                return Err(invalid_at(at("model_id"), "invalid model id"));
            }
            let kinds = r
                .kinds
                .clone()
                .unwrap_or_else(|| vec![ProposalKind::Tags, ProposalKind::Rating]);
            let mut seen = HashSet::new();
            if kinds.is_empty()
                || !kinds.iter().all(|k| {
                    matches!(k, ProposalKind::Tags | ProposalKind::Rating) && seen.insert(*k)
                })
            {
                return Err(invalid_at(
                    at("kinds"),
                    "kinds must be unique values of [tags, rating]",
                ));
            }
            let defaults = registry.get(&r.model_id).map(|m| m.thresholds);
            let general = threshold(
                r.general_threshold,
                defaults.map_or(0.5, |d| d.general),
                at("general_threshold"),
            )?;
            let character = threshold(
                r.character_threshold,
                defaults.map_or(0.5, |d| d.character),
                at("character_threshold"),
            )?;
            runs.push(AnnotateRun {
                provider: r.provider.clone(),
                model_id: r.model_id.clone(),
                kinds,
                general_threshold: general,
                character_threshold: character,
            });
        }
        for run in &runs {
            if registry.get(&run.model_id).is_none() {
                return Err(AppError::NotFound(format!("model {}", run.model_id)));
            }
        }
        for run in &runs {
            let model = registry.get(&run.model_id).expect("checked above");
            if let Some(problem) = registry.problem(model) {
                return Err(AppError::ModelUnavailable {
                    problem,
                    message: format!("model {} is unavailable", run.model_id),
                });
            }
        }
        let resource_class = if registry.runtime.active.is_some_and(|ep| ep.is_gpu()) {
            ResourceClass::Gpu
        } else {
            ResourceClass::Cpu
        };
        let subject = runs
            .iter()
            .map(|r| r.model_id.as_str())
            .collect::<Vec<_>>()
            .join(", ");
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let titles = tx.active_asset_titles(&req.assets)?;
        let mut job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::Annotate {
                runs,
                region: None,
                description: None,
            },
            Some(subject),
            now,
        );
        job.resource_class = resource_class;
        if titles.is_empty() {
            job.plan(0);
            job.start(now)?;
            job.finish(now);
            tx.insert_job(&job)?;
        } else {
            // 任务项已生成；开始处理资源之前先确认各模型的标签表可以读取（planned=false）
            job.total = Some(titles.len() as u64);
            tx.insert_job(&job)?;
            let items: Vec<JobItem> = titles
                .into_iter()
                .map(|(id, title)| JobItem {
                    key: id.to_string(),
                    label: title,
                })
                .collect();
            tx.insert_items(job.id, &items)?;
        }
        tx.commit()?;
        self.publish(Event::JobUpdated(job.id));
        self.ports.waker.wake();
        Ok(job.id)
    }

    /// 开始处理资源之前：读取各 run 所用模型的标签表（无法读取时任务整体失败，model_unavailable）；标签表
    /// 还没有登记为参考词库、或登记之后变了（例如文件变化后重新扫描了目录），先登记或按名称更新，提供方输出的
    /// 名称解析与新词条的分类都用它。不触碰资源库词表（unknown 的补全除外）。
    pub(crate) fn plan_annotate(&self, job: &Job, runs: &[AnnotateRun]) -> AppResult<Step> {
        let registry = self.ports.models.registry();
        let mut tables = Vec::with_capacity(runs.len());
        for run in runs {
            let info = registry.get(&run.model_id).cloned();
            match self.ports.models.tag_table(&run.model_id).and_then(|t| {
                info.ok_or_else(|| ModelError::NotFound(run.model_id.clone()))
                    .map(|i| (i, t))
            }) {
                Ok(t) => tables.push(t),
                Err(e) => {
                    let error = JobError::new(ErrorCode::ModelUnavailable, e.to_string());
                    let mut tx = self.ports.store.begin()?;
                    if let Some(mut fresh) = tx.job(job.id)? {
                        fresh.fail(error, self.ports.clock.now());
                        tx.update_job(&fresh)?;
                    }
                    tx.commit()?;
                    return Ok(Step::Finished(JobStatus::Failed));
                }
            }
        }
        // 所用模型的标签表登记失败时任务失败（提供方输出的名称解析要用它）；失败的模型已记录日志
        if let Some((_, e)) = self.register_tables(&tables).failed.into_iter().next() {
            return Err(e);
        }
        let mut tx = self.ports.store.begin()?;
        let mut fresh = tx
            .job(job.id)?
            .ok_or_else(|| AppError::NotFound(format!("job {}", job.id)))?;
        let total = tx.item_count(job.id)?;
        fresh.plan(total);
        tx.update_job(&fresh)?;
        tx.commit()?;
        Ok(Step::Continue(StepReport::default()))
    }

    fn take_prefetch(&self, job: JobId, key: &str) -> Option<Inputs> {
        let slot = self
            .prefetch
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .take()?;
        if slot.job != job || slot.key != key {
            return None; // 不再需要（例如任务被取消后重试）；线程自行结束
        }
        Some(slot.handle.join().unwrap_or_else(|_| {
            vec![Err(JobError::new(
                ErrorCode::Internal,
                "image preprocessing panicked",
            ))]
        }))
    }

    /// 预取当前项之后的下一个 pending 项：另一个线程解码并预处理，只保留预处理后的输入。
    fn spawn_prefetch(
        &self,
        job: JobId,
        current: &str,
        sessions: &[Arc<dyn TaggerSession>],
    ) -> AppResult<()> {
        let next = {
            let mut tx = self.ports.store.begin()?;
            let next = tx
                .next_pending_items(job, 2)?
                .into_iter()
                .find(|i| i.key != current);
            match next {
                Some(item) => {
                    let Ok(asset) = AssetId::parse(&item.key) else {
                        return Ok(());
                    };
                    match tx.asset_media(&asset)? {
                        Some((media, AssetStatus::Active)) => Some((item.key, asset, media)),
                        _ => None,
                    }
                }
                None => None,
            }
        };
        let Some((key, asset, media)) = next else {
            return Ok(());
        };
        let decoder = self.ports.decoder.clone();
        let path = self.ports.cas.path(&asset);
        let sessions = sessions.to_vec();
        let handle = std::thread::Builder::new()
            .name("annotate-prefetch".into())
            .spawn(move || prepare_inputs(decoder.as_ref(), &path, media, &sessions))?;
        *self.prefetch.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(Prefetch { job, key, handle });
        Ok(())
    }

    /// 记录一项的结果（不写基准）。
    fn finish_annotate_item(
        &self,
        job_id: JobId,
        item: &JobItem,
        result: ItemResult,
    ) -> AppResult<Step> {
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        tx.set_item_result(job_id, &item.key, &result)?;
        job.record(&result);
        tx.update_job(&job)?;
        tx.commit()?;
        Ok(Step::Continue(StepReport::default()))
    }

    /// 标注一项：资源 → 会话（加载失败时任务整体失败）→ 输入（流水线）→ 推理 → 一个写事务。
    pub(crate) fn annotate_item(
        &self,
        job: &Job,
        runs: &[AnnotateRun],
        item: &JobItem,
    ) -> AppResult<Step> {
        let asset = AssetId::parse(&item.key).map_err(|e| AppError::Internal(e.to_string()))?;
        let media = {
            let mut tx = self.ports.store.begin()?;
            tx.asset_media(&asset)?
        };
        let media = match media {
            Some((media, AssetStatus::Active)) => media,
            _ => return self.finish_annotate_item(job.id, item, not_found_item(&asset)),
        };
        let mut sessions = Vec::with_capacity(runs.len());
        for run in runs {
            let loaded = self.ports.models.session(&run.model_id)?;
            if loaded.load_ms.is_some() {
                self.publish(Event::SettingsChanged);
            }
            sessions.push(loaded.session);
        }
        let inputs = match self.take_prefetch(job.id, &item.key) {
            Some(inputs) if inputs.len() == sessions.len() => inputs,
            _ => prepare_inputs(
                self.ports.decoder.as_ref(),
                &self.ports.cas.path(&asset),
                media,
                &sessions,
            ),
        };
        self.spawn_prefetch(job.id, &item.key, &sessions)?;
        let mut outputs = Vec::with_capacity(sessions.len());
        for (session, input) in sessions.iter().zip(inputs) {
            let input = match input {
                Ok(input) => input,
                Err(error) => {
                    return self.finish_annotate_item(job.id, item, ItemResult::Failed(error));
                }
            };
            match session.infer(&input) {
                Ok(out) => outputs.push(out),
                Err(ModelError::Inference(m)) => {
                    let error =
                        JobError::new(ErrorCode::Internal, format!("inference failed: {m}"));
                    return self.finish_annotate_item(job.id, item, ItemResult::Failed(error));
                }
                Err(e) => return Err(e.into()),
            }
        }
        match self.write_annotation(job.id, runs, &sessions, &outputs, item, &asset) {
            // 只取决于内容的校验失败（写事务已回滚）：这一项不可重试地失败，任务继续；不能让整个任务失败
            // （重试同样会失败）
            Err(e @ (AppError::Invalid(_) | AppError::InvalidAt { .. })) => {
                let error = JobError::new(ErrorCode::InvalidRequest, e.to_string());
                self.finish_annotate_item(job.id, item, ItemResult::Failed(error))
            }
            other => other,
        }
    }

    /// 一个写事务：重读基准与设置，对每个 run 的每个类型判断自动填充或待审提议；同一资源的所有自动填充类型
    /// 合并为一个 auto_fill 修订。任务项结果在同一事务内提交，续跑与重试都不会产生重复的修订或提议。
    fn write_annotation(
        &self,
        job_id: JobId,
        runs: &[AnnotateRun],
        sessions: &[Arc<dyn TaggerSession>],
        outputs: &[TaggerOutput],
        item: &JobItem,
        asset: &AssetId,
    ) -> AppResult<Step> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        // 推理期间资源可能被移入回收站
        let current = match tx.baseline(asset)? {
            Some(b) if b.status == AssetStatus::Active => b,
            _ => {
                let result = not_found_item(asset);
                tx.set_item_result(job_id, &item.key, &result)?;
                job.record(&result);
                tx.update_job(&job)?;
                tx.commit()?;
                return Ok(Step::Continue(StepReport::default()));
            }
        };
        let settings = read_autofill(tx.as_mut())?;
        let content = load_content(tx.as_mut(), &current.content_hash)?;
        let mut results = Vec::with_capacity(runs.len());
        let mut resolvers = Vec::with_capacity(runs.len());
        for run in runs {
            resolvers.push(Resolver::provider(tx.as_mut(), &run.model_id)?);
        }
        for (((run, session), output), resolver) in
            runs.iter().zip(sessions).zip(outputs).zip(&resolvers)
        {
            results.push(RunOutput {
                tags: collect_tags(tx.as_mut(), run, session.tags(), output, resolver)?,
                rating: output.rating,
                version: session.version().to_string(),
            });
        }

        let allowed = auto_fill_allowed(current.review_state, current.protected);
        let mut autofill = Vec::new();
        let mut proposals = Vec::new();
        for (ri, run) in runs.iter().enumerate() {
            for kind in &run.kinds {
                if allowed && settings.source(*kind) == Some(run.provider.as_str()) {
                    autofill.push((ri, *kind));
                } else {
                    proposals.push((ri, *kind));
                }
            }
        }

        let mut counts = AnnotateCounts::default();
        let mut proposals_changed = false;
        let mut new_revision = None;
        let mut usage_changed = Vec::new();
        let mut base = content.clone();
        let mut base_revision = current.revision;

        // 自动填充：同一提供方、同一类型的待审提议一律被替代
        for (ri, kind) in &autofill {
            if let Some(mut latest) = tx.latest_proposal(asset, &runs[*ri].provider, *kind)?
                && latest.status == ProposalStatus::Pending
            {
                latest.supersede(now);
                tx.update_proposal(&latest)?;
                proposals_changed = true;
            }
        }
        if !autofill.is_empty() {
            let mut next = content.clone();
            let mut changed_kinds = Vec::new();
            for (ri, kind) in &autofill {
                let out = &results[*ri];
                match kind {
                    ProposalKind::Tags => {
                        let tags: Vec<String> = out.tags.iter().map(|t| t.name.clone()).collect();
                        if next.tags != tags {
                            next.tags = tags;
                            changed_kinds.push((*ri, *kind));
                        }
                    }
                    ProposalKind::Rating => {
                        let top = Some(out.rating.top().0);
                        if next.rating != top {
                            next.rating = top;
                            changed_kinds.push((*ri, *kind));
                        }
                    }
                    ProposalKind::Nl | ProposalKind::Items => {}
                }
            }
            // tags 替换后，条目中不再属于 tags 的关联词条一并去掉
            let tag_set: HashSet<String> = next.tags.iter().cloned().collect();
            for it in &mut next.items {
                it.terms.retain(|t| tag_set.contains(t));
            }
            // 自动填充的新词条按写入 tags 的提供方（模型）的参考词库取分类
            let resolver = &resolvers[changed_kinds
                .iter()
                .find(|(_, k)| *k == ProposalKind::Tags)
                .or(changed_kinds.first())
                .map_or(0, |(ri, _)| *ri)];
            let prepared = if changed_kinds.is_empty() {
                None
            } else {
                Some(BaselineCommitter::prepare(
                    tx.as_mut(),
                    &current,
                    CommitKind::AutoFill,
                    &next,
                    resolver,
                )?)
            };
            match prepared {
                Some(prepared) if prepared.changed => {
                    let mut applied = Vec::with_capacity(changed_kinds.len());
                    for (ri, kind) in &changed_kinds {
                        let out = &results[*ri];
                        let mut entries = match kind {
                            ProposalKind::Tags => tag_entries(
                                &content.tags,
                                &out.tags
                                    .iter()
                                    .map(|t| (t.name.clone(), t.confidence))
                                    .collect::<Vec<_>>(),
                            ),
                            _ => rating_entry(content.rating, &out.rating)
                                .into_iter()
                                .collect(),
                        };
                        for e in &mut entries {
                            e.resolution = EntryResolution::Applied;
                        }
                        let proposal = Proposal {
                            id: ProposalId(self.ports.ids.ulid()),
                            asset_id: asset.clone(),
                            provider: runs[*ri].provider.clone(),
                            provider_version: out.version.clone(),
                            params_hash: params_hash(&runs[*ri], *kind),
                            kind: *kind,
                            payload_json: payload(out, *kind),
                            entries,
                            base_revision: current.revision,
                            status: ProposalStatus::Applied,
                            created_at: now,
                            closed_at: Some(now),
                        };
                        tx.insert_proposal(&proposal)?;
                        applied.push(proposal.id);
                    }
                    let actor = &runs[changed_kinds[0].0].provider;
                    let written = BaselineCommitter::write(
                        tx.as_mut(),
                        &current,
                        &prepared,
                        actor,
                        applied,
                        now,
                        resolver,
                        &Default::default(),
                    )?;
                    counts.auto_filled += changed_kinds.len() as u64;
                    counts.unchanged += (autofill.len() - changed_kinds.len()) as u64;
                    counts.new_terms += written.new_terms;
                    usage_changed = written.usage_changed;
                    base = prepared.content;
                    base_revision = written.record.revision;
                    new_revision = Some(written.record.revision);
                    proposals_changed = true;
                }
                // 替换后内容不变：不写修订、不建提议
                _ => counts.unchanged += autofill.len() as u64,
            }
        }

        // 待审提议：相对于（自动填充之后的）基准计算条目
        for (ri, kind) in &proposals {
            let run = &runs[*ri];
            let out = &results[*ri];
            let mut entries: Vec<ProposalEntry> = match kind {
                ProposalKind::Tags => tag_entries(
                    &base.tags,
                    &out.tags
                        .iter()
                        .map(|t| (t.name.clone(), t.confidence))
                        .collect::<Vec<_>>(),
                ),
                _ => rating_entry(base.rating, &out.rating).into_iter().collect(),
            };
            let hash = params_hash(run, *kind);
            let latest = tx.latest_proposal(asset, &run.provider, *kind)?;
            let same_run = latest
                .as_ref()
                .is_some_and(|l| l.provider_version == out.version && l.params_hash == hash);
            if same_run && let Some(l) = &latest {
                entries = drop_rejected(entries, &l.entries);
            }
            let pending = latest.filter(|l| l.status == ProposalStatus::Pending);
            if same_run
                && pending
                    .as_ref()
                    .is_some_and(|l| same_open_keys(&entries, &l.entries))
            {
                counts.unchanged += 1;
                continue;
            }
            if let Some(mut l) = pending {
                l.supersede(now);
                tx.update_proposal(&l)?;
                proposals_changed = true;
            }
            if entries.is_empty() {
                counts.unchanged += 1;
                continue;
            }
            tx.insert_proposal(&Proposal {
                id: ProposalId(self.ports.ids.ulid()),
                asset_id: asset.clone(),
                provider: run.provider.clone(),
                provider_version: out.version.clone(),
                params_hash: hash,
                kind: *kind,
                payload_json: payload(out, *kind),
                entries,
                base_revision,
                status: ProposalStatus::Pending,
                created_at: now,
                closed_at: None,
            })?;
            proposals_changed = true;
            counts.proposed += 1;
        }

        // 问题条件：新的待审提议（verified / sampled 的资源）与自动填充改变的 usage（含新建的 unknown 词条）
        let issues = self.sync_issues(
            tx.as_mut(),
            &IssueChanges::assets([asset.clone()]).with_terms(usage_changed),
        )?;

        let result = ItemResult::Done {
            outcome: ItemOutcome::Annotated(counts),
            asset_id: Some(asset.clone()),
        };
        tx.set_item_result(job_id, &item.key, &result)?;
        job.record(&result);
        tx.update_job(&job)?;
        tx.commit()?;
        let changed = new_revision.is_some() || proposals_changed || !issues.assets.is_empty();
        Ok(Step::Continue(StepReport {
            asset: changed.then(|| asset.clone()),
            collections_changed: false,
            baseline: new_revision.map(|r| (asset.clone(), r)),
            proposals: proposals_changed.then(|| asset.clone()),
            terms_changed: counts.new_terms > 0,
            library_changed: changed,
            issues_changed: issues.changed,
            // 自动填充可以覆盖 open 批次中未保护的草稿成员：修订改变后它不再有升级资格，批次的计数不变
            ..StepReport::default()
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tag(name: &str, category: TagCategory, confidence: f64) -> ProviderTag {
        ProviderTag {
            name: name.into(),
            raw: name.into(),
            category,
            confidence,
        }
    }

    /// 超出上限时保留置信度最高的（同分时保留排在前面的），顺序不变（character 在前）。
    #[test]
    fn most_confident_keeps_the_top_tags_in_order() {
        let tags = vec![
            tag("alice", TagCategory::Character, 0.9),
            tag("bob", TagCategory::Character, 0.5),
            tag("a", TagCategory::General, 0.95),
            tag("b", TagCategory::General, 0.7),
            tag("c", TagCategory::General, 0.7),
            tag("d", TagCategory::General, 0.6),
        ];
        let names = |v: Vec<ProviderTag>| v.into_iter().map(|t| t.name).collect::<Vec<_>>();
        let kept = most_confident(
            tags.iter()
                .map(|t| tag(&t.name, t.category, t.confidence))
                .collect(),
            4,
        );
        assert_eq!(names(kept), ["alice", "a", "b", "c"]);
        let kept = most_confident(
            tags.iter()
                .map(|t| tag(&t.name, t.category, t.confidence))
                .collect(),
            3,
        );
        assert_eq!(names(kept), ["alice", "a", "b"], "同分时保留排在前面的");
        assert_eq!(names(most_confident(tags, 10)).len(), 6);
    }
}
