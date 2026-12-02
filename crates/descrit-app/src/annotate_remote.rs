//! 含远程 run（区域定位、画面描述）的标注任务。
//!
//! 每次开始执行（首次与重启后续跑）时读取提供方的配置与凭据、区域提供方的 `/info`，做成本次执行的快照
//! （[`RemoteSession`]）；提供方或模型已不存在、凭据缺失、`/info` 失败时任务整体失败。之后一步处理一批资源：
//! 1. 读事务：取一批 pending 项，读出资源与基准；
//! 2. tagger（本线程，与只有 tagger 的任务相同的解码与预处理，结果与单独运行时一致）；
//! 3. 读事务：tagger 输出的名称解析，参考所需的词条信息（分类、可定位、别名）；
//! 4. 每项一个线程：按远程 run 的长边上限解码，依次调用区域与 LLM 提供方（每个提供方同时的请求数由适配器的
//!    信号量限制）；按完成的顺序判断熔断，熔断时中止在途的请求；
//! 5. 每项一个写事务（规则见 `write_annotation`）。
//!
//! 被中止的项不写结果、保持 pending：取消之后被跳过，关闭服务之后下次启动续跑，熔断之后重试时继续。

use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError, mpsc};

use descrit_domain::prompt::desc::ReferenceOptions;
use descrit_domain::{
    AnnotateRun, AssetId, AssetStatus, BaselineContent, DescriptionRunSpec, ErrorCode, GateResult,
    ItemResult, ItemsSignals, Job, JobError, JobId, JobItem, JobStatus, MediaType, NlSignals,
    ProposalKind, ReferenceSize, RegionQuerySignal, RegionRunSpec, TermCategory, covered_terms,
    split_disagreements,
};
use serde_json::json;

use crate::acquire::{
    Breaker, DescriptionDone, DescriptionRunCtx, RegionDone, RegionRunCtx, RemoteInputs,
    StepFailure, TaggerTerm, TermFacts, run_description, run_region,
};
use crate::annotate::{collect_tags, media_job_error, not_found_item, prepare_inputs};
use crate::baseline::{canonical_json, load_content};
use crate::vocabulary::Resolver;
use crate::{
    App, AppError, AppResult, Cancel, EndpointError, Event, ModelError, RemoteError, Step,
    StepReport, TagCategory, TaggerOutput, TaggerSession,
};

/// 批的项数：2 × 各远程提供方 concurrency 的最小值，限制在 2–16。
const MIN_BATCH: usize = 2;
const MAX_BATCH: usize = 16;

/// 区域运行的快照。
pub(crate) struct RegionRun {
    pub spec: RegionRunSpec,
    pub ctx: RegionRunCtx,
    /// 提议的 params_hash（含实际使用的图像长边上限）
    pub params_hash: String,
}

/// 画面描述运行的快照。
pub(crate) struct DescriptionRun {
    pub spec: DescriptionRunSpec,
    pub ctx: DescriptionRunCtx,
    /// 提议的 params_hash（含模型的结构化输出方式、图像长边上限与最大输出 token）
    pub params_hash: String,
}

/// 本次执行的远程 run：提供方的配置、凭据与 `/info`（每次开始执行时读取一次），以及熔断的计数。
pub(crate) struct RemoteSession {
    region: Option<RegionRun>,
    description: Option<DescriptionRun>,
    batch: usize,
    /// 各远程 run 的图像长边上限的最大值（解码时缩小到它，适配器再按各自的上限缩小）
    max_edge: u32,
    /// 按提供方计数：区域、画面描述
    breakers: Mutex<[Breaker; 2]>,
}

impl RemoteSession {
    /// 这一步的提供方 id（错误中写明）。
    fn provider(&self, step: RemoteStep) -> &str {
        match step {
            RemoteStep::Region => self.region.as_ref().map(|r| r.spec.provider.as_str()),
            RemoteStep::Description => self.description.as_ref().map(|d| d.spec.provider.as_str()),
        }
        .unwrap_or_default()
    }
}

/// 一项的远程结果（写入时用）。
#[derive(Clone, Copy, Default)]
pub(crate) struct RemoteResults<'a> {
    pub region: Option<(&'a RegionRun, &'a RegionDone)>,
    pub description: Option<(&'a DescriptionRun, &'a DescriptionDone)>,
}

/// 远程处理的一步（失败信息中写明）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RemoteStep {
    Region,
    Description,
}

impl RemoteStep {
    fn as_str(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Description => "description",
        }
    }

    fn unavailable_code(self) -> ErrorCode {
        match self {
            Self::Region => ErrorCode::RegionUnavailable,
            Self::Description => ErrorCode::LlmUnavailable,
        }
    }
}

enum SessionStart {
    Ready(Arc<RemoteSession>),
    /// 任务整体失败
    Failed(JobError),
    /// 读取 `/info` 时被取消或服务正在关闭：这一步什么都不做
    Interrupted,
}

/// 一项的远程步骤都成功时的结果。
struct RemoteDone {
    region: Option<RegionDone>,
    description: Option<DescriptionDone>,
}

/// 一项在远程步骤中的结果。
enum RemoteOutcome {
    Done(Box<RemoteDone>),
    /// 解码失败（只取决于内容）
    Media(JobError),
    Failed {
        step: RemoteStep,
        failure: StepFailure,
    },
}

/// 批中一项的状态。
enum ItemState {
    /// 资源已不存在或在回收站
    Gone,
    /// 处理之前就被中止：保持 pending
    Interrupted,
    /// 结果已确定的失败（解码、tagger）
    Failed(JobError),
    /// 等待远程步骤
    Ready(Box<ReadyItem>),
    /// 远程步骤的结果；`after_trip` 为熔断之后才完成的
    Remote {
        ready: Box<ReadyItem>,
        outcome: RemoteOutcome,
        after_trip: bool,
    },
}

struct ReadyItem {
    media: MediaType,
    size: ReferenceSize,
    content: BaselineContent,
    outputs: Vec<TaggerOutput>,
    tagger: Vec<TaggerTerm>,
}

fn term_category(c: TagCategory) -> TermCategory {
    match c {
        TagCategory::General => TermCategory::General,
        TagCategory::Character => TermCategory::Character,
    }
}

/// NL 提议的信号（写入时计算：门槛按写入时的设置，分歧按写入后的 tags 归属）。
pub(crate) fn nl_signals(
    d: &DescriptionDone,
    gate: &GateResult,
    written_tags: &[String],
    base_nl_empty: bool,
) -> NlSignals {
    let (_, outside) = split_disagreements(written_tags, &d.disagreements);
    NlSignals {
        links_total: d.links_total,
        links_dropped: d.dropped,
        reference_terms: d.reference_terms.clone(),
        covered_terms: covered_terms(&d.salient_terms, &d.links),
        gate: gate.clone(),
        base_nl_empty,
        disagreements_outside_base: outside,
    }
}

/// nl 提议的 payload：信号，以及这次调用的记录（提示词版本、调用与尝试次数、修复的原因、用量、耗时、发送的图像）。
pub(crate) fn nl_payload(run: &DescriptionRun, d: &DescriptionDone, signals: &NlSignals) -> String {
    let usage = d.usage.map(|u| {
        json!({
            "input_tokens": u.input_tokens,
            "output_tokens": u.output_tokens,
        })
    });
    let value = json!({
        "signals": signals,
        "run": {
            "prompt_version": descrit_domain::prompt::desc::PROMPT_VERSION,
            "json_mode": run.ctx.json_mode,
            "nl_language": d.verdict,
            "calls": d.calls,
            "attempts": d.attempts,
            "repaired": d.repaired.map(|p| p.as_str()),
            "usage": usage,
            "latency_ms": d.latency.as_millis() as u64,
            "sent_images": d.sent_images.iter().map(|i| json!({
                "width": i.width,
                "height": i.height,
                "bytes": i.bytes,
            })).collect::<Vec<_>>(),
        },
    });
    canonical_json(&value)
}

/// 区域结果的信号。
pub(crate) fn items_signals(done: &RegionDone) -> ItemsSignals {
    ItemsSignals {
        queries: done
            .outcome
            .queries
            .iter()
            .map(|q| RegionQuerySignal {
                kind: q.kind,
                text: q.text.clone(),
                status: q.status,
                boxes: q.boxes,
            })
            .collect(),
        truncated_queries: done.plan.truncated,
        not_located: done.outcome.not_located.clone(),
        dropped_boxes: done.outcome.dropped_boxes,
        dropped_results: done.outcome.dropped_results,
    }
}

/// items 提议的 payload：信号、各查询给出的点（0–1000 的整数），以及这次调用的记录。
pub(crate) fn items_payload(run: &RegionRun, done: &RegionDone) -> String {
    let value = json!({
        "signals": items_signals(done),
        "points": done.outcome.queries.iter().map(|q| &q.points).collect::<Vec<_>>(),
        "run": {
            "model": run.ctx.info.model,
            "revision": run.ctx.info.revision,
            "adapter": run.ctx.info.adapter,
            "attempts": done.attempts,
            "latency_ms": done.latency.as_millis() as u64,
            "sent_image": done.sent_image.map(|i| json!({
                "width": i.width,
                "height": i.height,
                "bytes": i.bytes,
            })),
        },
    });
    canonical_json(&value)
}

impl App {
    /// 本次执行的远程 run 快照：没有时读取（任务每次开始执行时由 `claim_next` 清掉上一次的）。
    fn remote_session(
        &self,
        job: JobId,
        region: Option<&RegionRunSpec>,
        description: Option<&DescriptionRunSpec>,
        cancel: &Cancel,
    ) -> AppResult<SessionStart> {
        if let Some(s) = self
            .remote_sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&job)
        {
            return Ok(SessionStart::Ready(s.clone()));
        }
        let (region_record, llm_record) = {
            let mut tx = self.ports.store.begin()?;
            let region_record = match region {
                Some(r) => Some(tx.region_provider(r.name())?),
                None => None,
            };
            let llm_record = match description {
                Some(d) => Some(tx.llm_provider(d.names().0)?),
                None => None,
            };
            (region_record, llm_record)
        };
        let llm_failed = |message: String| {
            let provider = description.map_or("", |d| d.provider.as_str());
            Ok(SessionStart::Failed(JobError::remote(
                ErrorCode::LlmUnavailable,
                provider,
                message,
            )))
        };
        let region_failed = |message: String| {
            let provider = region.map_or("", |r| r.provider.as_str());
            Ok(SessionStart::Failed(JobError::remote(
                ErrorCode::RegionUnavailable,
                provider,
                message,
            )))
        };
        let mut concurrency = Vec::new();
        let mut max_edge = 0;

        // 先检查 LLM（不连接），再读取区域提供方的 /info
        let description = match (description, llm_record.flatten()) {
            (None, _) => None,
            (Some(spec), None) => {
                return llm_failed(format!("LLM provider {} no longer exists", spec.names().0));
            }
            (Some(spec), Some(record)) => {
                let (name, key) = spec.names();
                let Some(model) = record.model(key) else {
                    return llm_failed(format!(
                        "model {key} of LLM provider {name} no longer exists"
                    ));
                };
                let endpoint = match self.llm_endpoint(&record, true) {
                    Ok(e) => e,
                    Err(EndpointError::CredentialMissing(c)) => {
                        return llm_failed(format!(
                            "the credential {c} of LLM provider {name} does not exist"
                        ));
                    }
                    Err(EndpointError::Secrets(e)) => return Err(e.into()),
                };
                concurrency.push(record.concurrency);
                max_edge = max_edge.max(model.max_image_edge);
                Some(DescriptionRun {
                    spec: spec.clone(),
                    params_hash: spec.params_hash(
                        model.json_mode,
                        model.max_image_edge,
                        model.max_output_tokens,
                    ),
                    ctx: DescriptionRunCtx {
                        provider_version: model.provider_version(),
                        endpoint,
                        model: model.model.clone(),
                        json_mode: model.json_mode,
                        max_output_tokens: model.max_output_tokens,
                        max_image_edge: model.max_image_edge,
                        references: ReferenceOptions {
                            character: spec.character,
                            localizable: spec.localizable,
                            other_general: spec.other_general,
                            max_terms: spec.max_reference_terms as usize,
                        },
                        regions: spec.regions,
                    },
                })
            }
        };
        let region = match (region, region_record.flatten()) {
            (None, _) => None,
            (Some(spec), None) => {
                return region_failed(format!("region provider {} no longer exists", spec.name()));
            }
            (Some(spec), Some(record)) => {
                let endpoint = match self.region_endpoint(&record, true) {
                    Ok(e) => e,
                    Err(EndpointError::CredentialMissing(c)) => {
                        return region_failed(format!(
                            "the credential {c} of region provider {} does not exist",
                            record.name
                        ));
                    }
                    Err(EndpointError::Secrets(e)) => return Err(e.into()),
                };
                let info = match self.ports.region.info(&endpoint, cancel) {
                    Ok(info) => info,
                    Err(RemoteError::Cancelled) if cancel.load(Ordering::SeqCst) => {
                        return Ok(SessionStart::Interrupted);
                    }
                    Err(e) => {
                        return region_failed(format!(
                            "cannot read /info of region provider {}: {e}",
                            record.name
                        ));
                    }
                };
                let edge = info
                    .max_image_edge
                    .map_or(record.max_image_edge, |m| m.min(record.max_image_edge));
                concurrency.push(record.concurrency);
                max_edge = max_edge.max(edge);
                Some(RegionRun {
                    spec: spec.clone(),
                    params_hash: spec.params_hash(edge),
                    ctx: RegionRunCtx {
                        endpoint,
                        info,
                        max_image_edge: edge,
                        fixed: spec.fixed.clone(),
                        custom: spec.custom.clone(),
                        localizable_terms: spec.localizable_terms,
                        max_boxes_per_query: spec.max_boxes_per_query,
                    },
                })
            }
        };
        let least = concurrency.into_iter().min().unwrap_or(1) as usize;
        let session = Arc::new(RemoteSession {
            region,
            description,
            batch: (2 * least).clamp(MIN_BATCH, MAX_BATCH),
            max_edge,
            breakers: Mutex::new(Default::default()),
        });
        self.remote_sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(job, session.clone());
        Ok(SessionStart::Ready(session))
    }

    pub(crate) fn forget_remote_session(&self, job: JobId) {
        self.remote_sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&job);
    }

    /// 含远程 run 的标注任务的一步（一批资源）。
    pub(crate) fn annotate_remote_step(
        &self,
        job: &Job,
        runs: &[AnnotateRun],
        region: Option<&RegionRunSpec>,
        description: Option<&DescriptionRunSpec>,
    ) -> AppResult<Step> {
        let cancel = self.job_cancel(job.id);
        // 登记之后再看一次：取消请求可能在读出任务与登记之间到达（那时没有可置位的标记）
        let fresh = {
            let mut tx = self.ports.store.begin()?;
            tx.job(job.id)?
                .ok_or_else(|| AppError::NotFound(format!("job {}", job.id)))?
        };
        if fresh.cancel_requested || fresh.status != JobStatus::Running {
            self.forget_job_cancel(job.id);
            return Ok(Step::Continue(StepReport::default()));
        }
        let out = self.remote_batch(job, runs, region, description, &cancel);
        self.forget_job_cancel(job.id);
        out
    }

    fn remote_batch(
        &self,
        job: &Job,
        runs: &[AnnotateRun],
        region: Option<&RegionRunSpec>,
        description: Option<&DescriptionRunSpec>,
        cancel: &Cancel,
    ) -> AppResult<Step> {
        let session = match self.remote_session(job.id, region, description, cancel)? {
            SessionStart::Ready(s) => s,
            SessionStart::Interrupted => return Ok(Step::Continue(StepReport::default())),
            SessionStart::Failed(error) => {
                self.fail_annotate(job.id, error)?;
                return Ok(Step::Finished(JobStatus::Failed));
            }
        };
        let mut sessions: Vec<Arc<dyn TaggerSession>> = Vec::with_capacity(runs.len());
        for run in runs {
            let loaded = self.ports.models.session(&run.model_id)?;
            if loaded.load_ms.is_some() {
                self.publish(Event::SettingsChanged);
            }
            sessions.push(loaded.session);
        }

        // 1. 读事务：一批 pending 项、资源与基准
        let mut batch: Vec<(JobItem, AssetId, ItemState)> = Vec::new();
        {
            let mut tx = self.ports.store.begin()?;
            for item in tx.next_pending_items(job.id, session.batch)? {
                let asset =
                    AssetId::parse(&item.key).map_err(|e| AppError::Internal(e.to_string()))?;
                let media = match tx.asset_media(&asset)? {
                    Some((media, AssetStatus::Active)) => Some(media),
                    _ => None,
                };
                let state = match (media, tx.baseline(&asset)?) {
                    (Some(media), Some(b)) if b.status == AssetStatus::Active => {
                        ItemState::Ready(Box::new(ReadyItem {
                            media,
                            size: b.reference_size,
                            content: load_content(tx.as_mut(), &b.content_hash)?,
                            outputs: Vec::new(),
                            tagger: Vec::new(),
                        }))
                    }
                    _ => ItemState::Gone,
                };
                batch.push((item, asset, state));
            }
        }

        // 2. tagger（本线程）
        for (_, asset, state) in &mut batch {
            let ItemState::Ready(ready) = state else {
                continue;
            };
            if cancel.load(Ordering::SeqCst) {
                *state = ItemState::Interrupted;
                continue;
            }
            if sessions.is_empty() {
                continue;
            }
            let path = self.ports.cas.path(asset);
            let inputs = prepare_inputs(self.ports.decoder.as_ref(), &path, ready.media, &sessions);
            let mut failed = None;
            for (session, input) in sessions.iter().zip(inputs) {
                let input = match input {
                    Ok(input) => input,
                    Err(error) => {
                        failed = Some(error);
                        break;
                    }
                };
                match session.infer(&input) {
                    Ok(out) => ready.outputs.push(out),
                    Err(ModelError::Inference(m)) => {
                        failed = Some(JobError::new(
                            ErrorCode::Internal,
                            format!("tagger step failed: inference failed: {m}"),
                        ));
                        break;
                    }
                    Err(e) => return Err(e.into()),
                }
            }
            if let Some(error) = failed {
                *state = ItemState::Failed(error);
            }
        }

        // 3. 读事务：tagger 输出的名称解析，参考所需的词条信息
        let mut facts: HashMap<String, TermFacts> = HashMap::new();
        {
            let mut tx = self.ports.store.begin()?;
            let mut resolvers = Vec::with_capacity(runs.len());
            for run in runs {
                resolvers.push(Resolver::provider(tx.as_mut(), &run.model_id)?);
            }
            let mut looked_up: std::collections::HashSet<String> = Default::default();
            for (_, _, state) in &mut batch {
                let ItemState::Ready(ready) = state else {
                    continue;
                };
                for (ri, run) in runs.iter().enumerate() {
                    if !run.kinds.contains(&ProposalKind::Tags) {
                        continue;
                    }
                    let tags = collect_tags(
                        tx.as_mut(),
                        run,
                        sessions[ri].tags(),
                        &ready.outputs[ri],
                        &resolvers[ri],
                    )?;
                    ready.tagger.extend(tags.into_iter().map(|t| TaggerTerm {
                        name: t.name,
                        category: term_category(t.category),
                        confidence: t.confidence,
                    }));
                }
                let names: Vec<String> = ready
                    .content
                    .tags
                    .iter()
                    .cloned()
                    .chain(ready.tagger.iter().map(|t| t.name.clone()))
                    .collect();
                for name in names {
                    if !looked_up.insert(name.clone()) {
                        continue;
                    }
                    if let Some(term) = tx.term_by_name(&name)? {
                        let aliases = tx.term_aliases(term.id)?;
                        facts.insert(
                            name,
                            TermFacts {
                                category: term.category,
                                localizable: term.localizable,
                                aliases,
                            },
                        );
                    }
                }
            }
        }

        // 4. 每项一个线程调用远程提供方；按完成的顺序判断熔断
        let mut tripped: Option<(RemoteStep, StepFailure)> = None;
        let mut finished: Vec<Option<(RemoteOutcome, bool)>> = batch.iter().map(|_| None).collect();
        {
            let (done_tx, done_rx) = mpsc::channel::<(usize, RemoteOutcome)>();
            let facts = &facts;
            let session = &session;
            let batch = &batch;
            std::thread::scope(|scope| {
                for (i, (_, asset, state)) in batch.iter().enumerate() {
                    let ItemState::Ready(ready) = state else {
                        continue;
                    };
                    let done_tx = done_tx.clone();
                    let path = self.ports.cas.path(asset);
                    scope.spawn(move || {
                        let outcome = self.remote_item(session, &path, ready, facts, cancel);
                        let _ = done_tx.send((i, outcome));
                    });
                }
                drop(done_tx);
                for (i, outcome) in done_rx {
                    let after_trip = tripped.is_some();
                    if !after_trip && let Some(trip) = record_outcome(session, &outcome) {
                        tripped = Some(trip);
                        // 中止在途的请求：这些项保持 pending，重试时继续
                        cancel.store(true, Ordering::SeqCst);
                    }
                    finished[i] = Some((outcome, after_trip));
                }
            });
        }
        for ((_, _, state), done) in batch.iter_mut().zip(finished) {
            let Some((outcome, after_trip)) = done else {
                continue;
            };
            if let ItemState::Ready(ready) = std::mem::replace(state, ItemState::Interrupted) {
                *state = ItemState::Remote {
                    ready,
                    outcome,
                    after_trip,
                };
            }
        }

        // 5. 每项一个写事务
        let interrupted = tripped.is_some() || cancel.load(Ordering::SeqCst);
        let mut reports = Vec::new();
        for (item, asset, state) in batch {
            let result = match state {
                ItemState::Gone => Some(not_found_item(&asset)),
                ItemState::Failed(error) => Some(ItemResult::Failed(error)),
                ItemState::Interrupted | ItemState::Ready(_) => None,
                ItemState::Remote {
                    ready,
                    outcome,
                    after_trip,
                } => match outcome {
                    RemoteOutcome::Media(error) => Some(ItemResult::Failed(error)),
                    RemoteOutcome::Failed { step, failure } => item_failure(
                        session.provider(step),
                        step,
                        failure,
                        after_trip,
                        interrupted,
                    ),
                    RemoteOutcome::Done(done) => {
                        let remote = RemoteResults {
                            region: session.region.as_ref().zip(done.region.as_ref()),
                            description: session
                                .description
                                .as_ref()
                                .zip(done.description.as_ref()),
                        };
                        match self.write_annotation(
                            job.id,
                            runs,
                            &sessions,
                            &ready.outputs,
                            &item,
                            &asset,
                            &remote,
                        ) {
                            Ok(Step::Continue(report)) => {
                                reports.push(report);
                                None
                            }
                            Ok(Step::Finished(_)) => None,
                            // 只取决于内容的校验失败（写事务已回滚）：这一项不可重试地失败
                            Err(e @ (AppError::Invalid(_) | AppError::InvalidAt { .. })) => {
                                Some(ItemResult::Failed(JobError::new(
                                    ErrorCode::InvalidRequest,
                                    e.to_string(),
                                )))
                            }
                            Err(e) => return Err(e),
                        }
                    }
                },
            };
            if let Some(result) = result {
                self.finish_annotate_item(job.id, &item, result)?;
            }
        }

        let report = StepReport {
            items: reports,
            ..StepReport::default()
        };
        if let Some((step, failure)) = tripped {
            let code = step.unavailable_code();
            let provider = session.provider(step);
            let error = match &failure {
                StepFailure::Invalid(m) => JobError::remote(
                    ErrorCode::ProviderOutputInvalid,
                    provider,
                    format!(
                        "{provider} gave unusable output for {} consecutive items; last: {m}",
                        crate::acquire::BREAKER_INVALID
                    ),
                ),
                StepFailure::Unavailable(m) => JobError::remote(
                    code,
                    provider,
                    format!(
                        "{provider} was unavailable for {} consecutive items; last: {m}",
                        crate::acquire::BREAKER_UNAVAILABLE
                    ),
                ),
                other => {
                    JobError::remote(code, provider, format!("{provider}: {}", other.message()))
                }
            };
            self.fail_annotate(job.id, error)?;
        }
        // 熔断时任务已经失败：仍然返回这一批的变化，下一步看到任务已结束
        Ok(Step::Continue(report))
    }

    /// 一项的远程步骤（在项的线程中执行，不碰数据库）。
    fn remote_item(
        &self,
        session: &RemoteSession,
        path: &std::path::Path,
        ready: &ReadyItem,
        facts: &HashMap<String, TermFacts>,
        cancel: &Cancel,
    ) -> RemoteOutcome {
        let image = match self
            .ports
            .decoder
            .decode_scaled(path, ready.media, session.max_edge)
        {
            Ok(img) => Arc::new(img),
            Err(e) => return RemoteOutcome::Media(media_job_error(e)),
        };
        let inputs = RemoteInputs {
            image: &image,
            size: ready.size,
            base: &ready.content,
            tagger: &ready.tagger,
            facts,
        };
        let region = match &session.region {
            Some(r) => match run_region(self.ports.region.as_ref(), &r.ctx, &inputs, cancel) {
                Ok(done) => Some(done),
                Err(failure) => {
                    return RemoteOutcome::Failed {
                        step: RemoteStep::Region,
                        failure,
                    };
                }
            },
            None => None,
        };
        let description = match &session.description {
            Some(d) => match run_description(
                self.ports.llm.as_ref(),
                &d.ctx,
                &inputs,
                region.as_ref(),
                cancel,
            ) {
                Ok(done) => Some(done),
                Err(failure) => {
                    return RemoteOutcome::Failed {
                        step: RemoteStep::Description,
                        failure,
                    };
                }
            },
            None => None,
        };
        RemoteOutcome::Done(Box::new(RemoteDone {
            region,
            description,
        }))
    }

    /// 任务整体失败（开始执行时提供方不可用，或熔断）；清掉本次执行的快照。
    fn fail_annotate(&self, id: JobId, error: JobError) -> AppResult<()> {
        tracing::warn!(job_id = %id, code = error.code.as_str(), message = %error.message, "annotate job failed");
        let mut tx = self.ports.store.begin()?;
        if let Some(mut job) = tx.job(id)?
            && !job.status.is_finished()
        {
            job.fail(error, self.ports.clock.now());
            tx.update_job(&job)?;
        }
        tx.commit()?;
        self.forget_remote_session(id);
        Ok(())
    }
}

/// 按完成的顺序记一项的结果；返回因此触发的熔断（步骤与原因）。
fn record_outcome(
    session: &RemoteSession,
    outcome: &RemoteOutcome,
) -> Option<(RemoteStep, StepFailure)> {
    let mut breakers = session
        .breakers
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    let [region, description] = &mut *breakers;
    match outcome {
        RemoteOutcome::Media(_) => None,
        RemoteOutcome::Done(done) => {
            if done.region.is_some() {
                region.record(Ok(()));
            }
            if done.description.is_some() {
                description.record(Ok(()));
            }
            None
        }
        RemoteOutcome::Failed { step, failure } => {
            let breaker = match step {
                RemoteStep::Region => region,
                RemoteStep::Description => {
                    // 区域一步已经成功
                    if session.region.is_some() {
                        region.record(Ok(()));
                    }
                    description
                }
            };
            if breaker.record(Err(failure)) {
                breaker.tripped().map(|f| (*step, f.clone()))
            } else {
                None
            }
        }
    }
}

/// 远程步骤失败的项：结果（None 为保持 pending）。熔断之后才完成的项、鉴权失败或 404 的项、被中止的项保持
/// pending；其余按类别失败（失败信息写明是哪一步）。
fn item_failure(
    provider: &str,
    step: RemoteStep,
    failure: StepFailure,
    after_trip: bool,
    interrupted: bool,
) -> Option<ItemResult> {
    let failed = |code: ErrorCode, m: &str| {
        Some(ItemResult::Failed(JobError::remote(
            code,
            provider,
            format!("{} step failed: {m}", step.as_str()),
        )))
    };
    match failure {
        // 没有中止却报告了中止（适配器的问题）：按不可用失败，避免这一项一直 pending、任务反复执行
        StepFailure::Cancelled if !interrupted => failed(
            step.unavailable_code(),
            "the request was interrupted without a cancel request",
        ),
        StepFailure::Cancelled | StepFailure::Fatal(_) => None,
        _ if after_trip => None,
        StepFailure::Unavailable(m) => failed(step.unavailable_code(), &m),
        StepFailure::Invalid(m) => failed(ErrorCode::ProviderOutputInvalid, &m),
        StepFailure::Refused(m) => failed(ErrorCode::ProviderRefused, &m),
    }
}
