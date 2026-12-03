//! 标注任务（annotate）：提交、逐项推理并在一个事务里写入自动填充或
//! 待审提议。推理当前项时，另一个线程解码与预处理下一项（流水线）。模型标签表不导入资源库词表：它登记为
//! 参考词库（`references`），提供方输出按名称解析。

use std::collections::HashSet;
use std::sync::Arc;
use std::thread::JoinHandle;

use descrit_domain::prompt::{PresetId, PromptPurpose, PromptRef};
use descrit_domain::{
    AnnotateCounts, AnnotateRun, AssetId, AssetStatus, BaselineContent, CommitKind,
    DEFAULT_OVERLAP_IOU, DescriptionRunSpec, EntryResolution, ErrorCode, GateInput, ItemOutcome,
    ItemResult, Job, JobError, JobId, JobItem, JobParams, JobStatus, MAX_OVERLAP_IOU, MAX_TAGS,
    MIN_OVERLAP_IOU, MediaType, PROVIDER_WD14, Proposal, ProposalEntry, ProposalId, ProposalKind,
    ProposalStatus, RatingScores, RegionQueryKind, RegionRunSpec, ResourceClass, auto_fill_allowed,
    cascade_links, drop_rejected, evaluate_gate, normalize_custom_queries, parse_llm_provider_id,
    parse_region_provider_id, rating_entry, round_confidence, same_open_keys, split_disagreements,
    tag_entries, valid_model_id,
};
use serde_json::json;

use crate::annotate_remote::{RemoteResults, items_payload, nl_payload, nl_signals};
use crate::baseline::{BaselineCommitter, canonical_json, load_content, sha256_hex};
use crate::issues::IssueChanges;
use crate::prompts::resolve_prompt;
use crate::vocabulary::Resolver;
use crate::{
    App, AppError, AppResult, Event, MediaErrorKind, ModelError, ModelRegistry, PreparedInput,
    RemoteRunProblem, Step, StepReport, TagCategory, TagTable, TaggerOutput, TaggerSession, Tx,
    read_autofill, read_nl_gate,
};

/// WD14 的运行（契约 `TaggerRun`）；阈值与类型省略时取模型的默认值与 [tags, rating]。
#[derive(Clone, Debug, PartialEq)]
pub struct RunRequest {
    pub provider: String,
    pub model_id: String,
    pub kinds: Option<Vec<ProposalKind>>,
    pub general_threshold: Option<f64>,
    pub character_threshold: Option<f64>,
}

/// 区域运行（契约 `RegionRun`）；省略的字段取默认值：只查可定位词条，每个查询至多 4 个框，合并相关查询的
/// 重复框（IoU 下限 0.8）。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RegionRunRequest {
    pub provider: String,
    pub localizable_terms: Option<bool>,
    pub custom: Option<Vec<String>>,
    pub fixed: Option<Vec<RegionQueryKind>>,
    pub max_boxes_per_query: Option<u32>,
    pub merge_related: Option<bool>,
    pub overlap_iou: Option<f64>,
}

/// 画面描述运行（契约 `DescriptionRun`）；省略的参考类别为 true，参考词条至多 48 个。
#[derive(Clone, Debug, Default, PartialEq)]
pub struct DescriptionRunRequest {
    pub provider: String,
    pub character: Option<bool>,
    pub localizable: Option<bool>,
    pub other_general: Option<bool>,
    pub regions: Option<bool>,
    pub max_reference_terms: Option<u32>,
    /// 所用的提示词预设与版本（契约 `PromptRef`）；省略时为内置预设
    pub prompt: Option<PromptRefRequest>,
}

/// 契约 `PromptRef`（未校验）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptRefRequest {
    pub preset: String,
    /// None 为跟随最新版本
    pub version: Option<i64>,
}

/// 一个运行（契约 `AnnotatorRun`）。
#[derive(Clone, Debug, PartialEq)]
pub enum AnnotatorRun {
    Tagger(RunRequest),
    Region(RegionRunRequest),
    Description(DescriptionRunRequest),
}

impl AnnotatorRun {
    fn provider(&self) -> &str {
        match self {
            Self::Tagger(r) => &r.provider,
            Self::Region(r) => &r.provider,
            Self::Description(r) => &r.provider,
        }
    }
}

impl From<RunRequest> for AnnotatorRun {
    fn from(r: RunRequest) -> Self {
        Self::Tagger(r)
    }
}

/// 对一组资源运行标注（资源由调用方从 Selection 展开）。
#[derive(Clone, Debug, PartialEq)]
pub struct AnnotateRequest {
    pub assets: Vec<AssetId>,
    pub runs: Vec<AnnotatorRun>,
}

const MAX_RUNS: usize = 4;
const DEFAULT_MAX_BOXES: u32 = 4;
const MAX_BOXES: u32 = 16;
const DEFAULT_REFERENCE_TERMS: u32 = 48;
const MAX_REFERENCE_TERMS: u32 = 128;

pub(crate) type Inputs = Vec<Result<PreparedInput, JobError>>;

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

/// 校验 WD14 的运行并补全默认值（模型是否存在、是否可用在之后检查）。
fn tagger_run(
    r: &RunRequest,
    registry: &ModelRegistry,
    at: &dyn Fn(&str) -> String,
) -> AppResult<AnnotateRun> {
    if r.provider != PROVIDER_WD14 {
        return Err(invalid_at(
            at("provider"),
            format!("unknown provider {}", r.provider),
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
        || !kinds
            .iter()
            .all(|k| matches!(k, ProposalKind::Tags | ProposalKind::Rating) && seen.insert(*k))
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
    Ok(AnnotateRun {
        provider: r.provider.clone(),
        model_id: r.model_id.clone(),
        kinds,
        general_threshold: general,
        character_threshold: character,
    })
}

/// 校验区域运行并补全默认值；自定义查询去掉首尾空白（规范化之后才写进任务参数与参数哈希）。
fn region_run(r: &RegionRunRequest, at: &dyn Fn(&str) -> String) -> AppResult<RegionRunSpec> {
    if parse_region_provider_id(&r.provider).is_none() {
        return Err(invalid_at(at("provider"), "provider must be region:<name>"));
    }
    let fixed = r.fixed.clone().unwrap_or_default();
    for (j, k) in fixed.iter().enumerate() {
        let fixed_kind = matches!(
            k,
            RegionQueryKind::Watermark | RegionQueryKind::Text | RegionQueryKind::Border
        );
        if !fixed_kind || fixed[..j].contains(k) {
            return Err(invalid_at(
                format!("{}[{j}]", at("queries.fixed")),
                "fixed queries must be unique values of [watermark, text, border]",
            ));
        }
    }
    let raw = r.custom.clone().unwrap_or_default();
    for (j, q) in raw.iter().enumerate() {
        if raw[..j].contains(q) {
            return Err(invalid_at(
                format!("{}[{j}]", at("queries.custom")),
                "custom queries must be unique",
            ));
        }
    }
    let custom = normalize_custom_queries(&raw, &at("queries.custom"))?;
    let localizable_terms = r.localizable_terms.unwrap_or(true);
    if !localizable_terms && custom.is_empty() && fixed.is_empty() {
        return Err(invalid_at(
            at("queries"),
            "at least one of localizable_terms, custom and fixed is required",
        ));
    }
    let max_boxes = r.max_boxes_per_query.unwrap_or(DEFAULT_MAX_BOXES);
    if !(1..=MAX_BOXES).contains(&max_boxes) {
        return Err(invalid_at(
            at("max_boxes_per_query"),
            format!("max_boxes_per_query must be in 1..={MAX_BOXES}"),
        ));
    }
    let overlap_iou = r.overlap_iou.unwrap_or(DEFAULT_OVERLAP_IOU);
    if !(MIN_OVERLAP_IOU..=MAX_OVERLAP_IOU).contains(&overlap_iou) {
        return Err(invalid_at(
            at("overlap_iou"),
            format!("overlap_iou must be in [{MIN_OVERLAP_IOU}, {MAX_OVERLAP_IOU}]"),
        ));
    }
    Ok(RegionRunSpec {
        provider: r.provider.clone(),
        localizable_terms,
        custom,
        fixed,
        max_boxes_per_query: max_boxes,
        merge_related: r.merge_related.unwrap_or(true),
        overlap_iou,
    })
}

/// 校验画面描述运行并补全默认值。
fn description_run(
    r: &DescriptionRunRequest,
    at: &dyn Fn(&str) -> String,
) -> AppResult<DescriptionRunSpec> {
    if parse_llm_provider_id(&r.provider).is_none() {
        return Err(invalid_at(
            at("provider"),
            "provider must be llm:<provider>/<model key>",
        ));
    }
    let max_terms = r.max_reference_terms.unwrap_or(DEFAULT_REFERENCE_TERMS);
    if max_terms > MAX_REFERENCE_TERMS {
        return Err(invalid_at(
            at("max_reference_terms"),
            format!("max_reference_terms must be in 0..={MAX_REFERENCE_TERMS}"),
        ));
    }
    let prompt = match &r.prompt {
        None => PromptRef::builtin(PromptPurpose::AcquireDescription),
        Some(p) => {
            let version = match p.version {
                None => None,
                Some(v) => Some(u32::try_from(v).ok().filter(|v| *v >= 1).ok_or_else(|| {
                    invalid_at(at("prompt.version"), "version must be a positive integer")
                })?),
            };
            let preset = PresetId::parse(&p.preset).map_err(|_| {
                invalid_at(
                    at("prompt"),
                    format!("prompt preset {} does not exist", p.preset),
                )
            })?;
            PromptRef { preset, version }
        }
    };
    Ok(DescriptionRunSpec {
        provider: r.provider.clone(),
        character: r.character.unwrap_or(true),
        localizable: r.localizable.unwrap_or(true),
        other_general: r.other_general.unwrap_or(true),
        regions: r.regions.unwrap_or(true),
        max_reference_terms: max_terms,
        prompt,
    })
}

pub(crate) fn not_found_item(asset: &AssetId) -> ItemResult {
    ItemResult::Failed(JobError::new(
        ErrorCode::NotFound,
        format!("asset {asset} no longer exists or is in the trash"),
    ))
}

/// 解码失败（只取决于内容，不可重试）。
pub(crate) fn media_job_error(e: crate::MediaError) -> JobError {
    match e.kind {
        MediaErrorKind::TooLarge => {
            JobError::new(ErrorCode::MediaTooLarge, format!("image is too large: {e}"))
        }
        MediaErrorKind::Unreadable => JobError::new(
            ErrorCode::UnsupportedMedia,
            format!("cannot decode image: {e}"),
        ),
    }
}

/// 解码一次，再按每个会话预处理。解码失败（只取决于内容）对每个会话都是同一个错误。
pub(crate) fn prepare_inputs(
    decoder: &dyn crate::ImageDecoder,
    path: &std::path::Path,
    media: MediaType,
    sessions: &[Arc<dyn TaggerSession>],
) -> Inputs {
    let image = match decoder.decode(path, media) {
        Ok(img) => img,
        Err(e) => {
            let error = media_job_error(e);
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
pub(crate) struct ProviderTag {
    pub name: String,
    /// 提供方给出的原名（payload 中记录）
    raw: String,
    pub category: TagCategory,
    pub confidence: f64,
}

/// 结果的来源：第几个 tagger run，或远程 run。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    Tagger(usize),
    Region,
    Description,
}

/// 一个运行的推理结果整理为自动填充与提议所需的数据。
struct RunOutput {
    /// character（置信度降序）在前、general（置信度降序）在后；同名只保留第一次出现
    tags: Vec<ProviderTag>,
    rating: RatingScores,
    version: String,
}

pub(crate) fn collect_tags(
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
    /// 提交标注任务：校验 runs、模型与远程提供方的可用性（不连接提供方），展开为 active 资源的任务项（每个资源一项，
    /// 标签为标题）。没有资源时任务立即 done（total 0）。
    pub fn annotate(&self, req: AnnotateRequest) -> AppResult<JobId> {
        if req.runs.is_empty() || req.runs.len() > MAX_RUNS {
            return Err(AppError::Invalid(format!(
                "runs must have 1..={MAX_RUNS} items"
            )));
        }
        let registry = self.ports.models.registry();
        let mut providers = HashSet::new();
        let mut runs = Vec::with_capacity(req.runs.len());
        let mut region = None;
        let mut description = None;
        let mut description_index = 0;
        for (i, r) in req.runs.iter().enumerate() {
            let at = |field: &str| format!("runs[{i}].{field}");
            if !providers.insert(r.provider()) {
                return Err(invalid_at(
                    at("provider"),
                    format!("duplicate provider {}", r.provider()),
                ));
            }
            match r {
                AnnotatorRun::Tagger(r) => runs.push(tagger_run(r, &registry, &at)?),
                AnnotatorRun::Region(r) => {
                    if region.is_some() {
                        return Err(invalid_at(format!("runs[{i}]"), "at most one region run"));
                    }
                    region = Some(region_run(r, &at)?);
                }
                AnnotatorRun::Description(r) => {
                    if description.is_some() {
                        return Err(invalid_at(
                            format!("runs[{i}]"),
                            "at most one description run",
                        ));
                    }
                    description = Some(description_run(r, &at)?);
                    description_index = i;
                }
            }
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
        // 引用的提示词预设与版本存在、用途是画面描述（不存在时 400，在提供方的检查之前）
        if let Some(d) = &description {
            let mut tx = self.ports.store.begin()?;
            if resolve_prompt(tx.as_mut(), PromptPurpose::AcquireDescription, &d.prompt)?.is_none()
            {
                return Err(invalid_at(
                    format!("runs[{description_index}].prompt"),
                    format!(
                        "prompt preset {} has no version {} for acquire.description",
                        d.prompt.preset,
                        d.prompt
                            .version
                            .map_or_else(|| "(latest)".to_string(), |v| v.to_string())
                    ),
                ));
            }
        }
        self.check_remote_runs(region.as_ref(), description.as_ref())?;
        // 资源类：有画面描述时为 llm，否则有区域时为 net，否则按推理运行库
        let resource_class = if description.is_some() {
            ResourceClass::Llm
        } else if region.is_some() {
            ResourceClass::Net
        } else if registry.runtime.active.is_some_and(|ep| ep.is_gpu()) {
            ResourceClass::Gpu
        } else {
            ResourceClass::Cpu
        };
        // 各 run 的标签（tagger 为 model_id，远程 run 为提供方 id），按请求中的顺序
        let subject = req
            .runs
            .iter()
            .map(|r| match r {
                AnnotatorRun::Tagger(r) => r.model_id.as_str(),
                other => other.provider(),
            })
            .collect::<Vec<_>>()
            .join(", ");
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let titles = tx.active_asset_titles(&req.assets)?;
        let mut job = Job::new(
            JobId(self.ports.ids.ulid()),
            JobParams::Annotate {
                runs,
                region,
                description,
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

    /// 提交时检查远程提供方（不连接）：提供方或 LLM 提供方下的模型不存在、引用的凭据不存在时 409
    /// （`llm_unavailable` / `region_unavailable`，details.provider 与 details.problem）。
    fn check_remote_runs(
        &self,
        region: Option<&RegionRunSpec>,
        description: Option<&DescriptionRunSpec>,
    ) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        if let Some(r) = region {
            let credential = match tx.region_provider(r.name())? {
                None => None,
                Some(p) => Some(p.credential),
            };
            self.check_remote(
                ErrorCode::RegionUnavailable,
                &r.provider,
                credential,
                "region provider",
            )?;
        }
        if let Some(d) = description {
            let (name, key) = d.names();
            let credential = match tx.llm_provider(name)? {
                Some(p) if p.model(key).is_some() => Some(p.credential),
                _ => None,
            };
            self.check_remote(
                ErrorCode::LlmUnavailable,
                &d.provider,
                credential,
                "LLM model",
            )?;
        }
        Ok(())
    }

    fn check_remote(
        &self,
        code: ErrorCode,
        provider: &str,
        credential: Option<Option<String>>,
        what: &str,
    ) -> AppResult<()> {
        let Some(credential) = credential else {
            return Err(AppError::RemoteUnavailable {
                code,
                provider: provider.to_string(),
                problem: RemoteRunProblem::NotFound,
                message: format!("{what} {provider} does not exist"),
            });
        };
        if self.problem_of(credential.as_deref())?.is_some() {
            return Err(AppError::RemoteUnavailable {
                code,
                provider: provider.to_string(),
                problem: RemoteRunProblem::CredentialMissing,
                message: format!(
                    "the credential {} of {what} {provider} does not exist",
                    credential.unwrap_or_default()
                ),
            });
        }
        Ok(())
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
    pub(crate) fn finish_annotate_item(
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
        match self
            .write_annotation(
                job.id,
                runs,
                &sessions,
                &outputs,
                item,
                &asset,
                &RemoteResults::default(),
            )
            .map(|(step, _)| step)
        {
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
    ///
    /// 远程 run：区域的 items 与画面描述的 nl 同样按自动填充来源判断（nl 另需门槛通过、基准的 nl 为 null）；
    /// 自动填充整体替换 tags 或 items 后，NL 的链接随之级联。画面描述的分歧中，词条在写入后的 tags 中的成为
    /// 同一提供方名下的 tags 提议（只有 remove 条目，永远是待审），其余记在 NL 提议的信号中。
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn write_annotation(
        &self,
        job_id: JobId,
        runs: &[AnnotateRun],
        sessions: &[Arc<dyn TaggerSession>],
        outputs: &[TaggerOutput],
        item: &JobItem,
        asset: &AssetId,
        remote: &RemoteResults<'_>,
    ) -> AppResult<(Step, Vec<(Source, ProposalId)>)> {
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
                return Ok((Step::Continue(StepReport::default()), Vec::new()));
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
        // 画面描述的门槛：按写入时的设置计算
        let gate = match remote.description {
            Some((_, d)) => {
                let gate_settings = read_nl_gate(tx.as_mut())?;
                Some(evaluate_gate(
                    &gate_settings,
                    &GateInput {
                        nl: &d.nl,
                        verdict: d.verdict,
                        links_total: d.links_total,
                        dropped: d.dropped,
                        salient_terms: &d.salient_terms,
                        links: &d.links,
                    },
                ))
            }
            None => None,
        };
        let base_nl_empty = content.nl.is_none();

        let allowed = auto_fill_allowed(current.review_state, current.protected);
        let mut autofill: Vec<(Source, ProposalKind)> = Vec::new();
        let mut proposals: Vec<(Source, ProposalKind)> = Vec::new();
        let mut route = |src: Source, kind: ProposalKind, provider: &str, extra: bool| {
            if allowed && extra && settings.source(kind) == Some(provider) {
                autofill.push((src, kind));
            } else {
                proposals.push((src, kind));
            }
        };
        for (ri, run) in runs.iter().enumerate() {
            for kind in &run.kinds {
                route(Source::Tagger(ri), *kind, &run.provider, true);
            }
        }
        if let Some((r, _)) = remote.region {
            route(Source::Region, ProposalKind::Items, &r.spec.provider, true);
        }
        if let Some((d, _)) = remote.description {
            // 只填入空白的 NL，且要通过门槛
            let gate_passed = gate.as_ref().is_some_and(|g| g.passed);
            route(
                Source::Description,
                ProposalKind::Nl,
                &d.spec.provider,
                base_nl_empty && gate_passed,
            );
            // 分歧：永远是待审（LLM 不能作为 tags 的主来源）
            proposals.push((Source::Description, ProposalKind::Tags));
        }

        let provider_of = |src: Source| -> &str {
            match src {
                Source::Tagger(ri) => &runs[ri].provider,
                Source::Region => &remote.region.expect("region result").0.spec.provider,
                Source::Description => {
                    &remote
                        .description
                        .expect("description result")
                        .0
                        .spec
                        .provider
                }
            }
        };
        let version_of = |src: Source| -> String {
            match src {
                Source::Tagger(ri) => results[ri].version.clone(),
                Source::Region => remote
                    .region
                    .expect("region result")
                    .1
                    .provider_version
                    .clone(),
                Source::Description => remote
                    .description
                    .expect("description result")
                    .0
                    .ctx
                    .provider_version
                    .clone(),
            }
        };
        let hash_of = |src: Source, kind: ProposalKind| -> String {
            match src {
                Source::Tagger(ri) => params_hash(&runs[ri], kind),
                Source::Region => remote.region.expect("region result").0.params_hash.clone(),
                Source::Description => remote
                    .description
                    .expect("description result")
                    .0
                    .params_hash
                    .clone(),
            }
        };
        // 相对于 `base` 的条目（已满足的不列出）
        let entries_of = |src: Source, kind: ProposalKind, base: &BaselineContent| match src {
            Source::Tagger(ri) => {
                let out = &results[ri];
                match kind {
                    ProposalKind::Tags => tag_entries(
                        &base.tags,
                        &out.tags
                            .iter()
                            .map(|t| (t.name.clone(), t.confidence))
                            .collect::<Vec<_>>(),
                    ),
                    _ => rating_entry(base.rating, &out.rating).into_iter().collect(),
                }
            }
            Source::Region => remote
                .region
                .expect("region result")
                .1
                .outcome
                .entries
                .iter()
                .filter(|e| !base.items.iter().any(|b| b.id == e.item.id))
                .cloned()
                .map(|e| e.into_proposal_entry())
                .collect(),
            Source::Description => {
                let d = remote.description.expect("description result").1;
                match kind {
                    ProposalKind::Nl if base.nl.as_deref() != Some(d.nl.as_str()) => {
                        vec![ProposalEntry::nl(&d.nl, d.links.clone())]
                    }
                    ProposalKind::Tags => split_disagreements(&base.tags, &d.disagreements).0,
                    _ => Vec::new(),
                }
            }
        };
        // payload：NL 的信号按写入后的 tags 计算分歧的归属
        let payload_of = |src: Source, kind: ProposalKind, written: &BaselineContent| -> String {
            match src {
                Source::Tagger(ri) => payload(&results[ri], kind),
                Source::Region => {
                    let (r, done) = remote.region.expect("region result");
                    items_payload(r, done)
                }
                Source::Description => {
                    let (d, done) = remote.description.expect("description result");
                    match kind {
                        ProposalKind::Nl => {
                            let gate = gate.as_ref().expect("gate of a description");
                            nl_payload(
                                d,
                                done,
                                &nl_signals(done, gate, &written.tags, base_nl_empty),
                            )
                        }
                        _ => canonical_json(&json!({})),
                    }
                }
            }
        };

        let mut counts = AnnotateCounts::default();
        let mut proposals_changed = false;
        let mut new_revision = None;
        let mut usage_changed = Vec::new();
        let mut base = content.clone();
        let mut base_revision = current.revision;
        // 这次写入的提议（调用记录中带上各步产生的）
        let mut written: Vec<(Source, ProposalId)> = Vec::new();

        // 自动填充：同一提供方、同一类型的待审提议一律被替代
        for (src, kind) in &autofill {
            if let Some(mut latest) = tx.latest_proposal(asset, provider_of(*src), *kind)?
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
            for (src, kind) in &autofill {
                let changed = match (src, kind) {
                    (Source::Tagger(ri), ProposalKind::Tags) => {
                        let tags: Vec<String> =
                            results[*ri].tags.iter().map(|t| t.name.clone()).collect();
                        let changed = next.tags != tags;
                        next.tags = tags;
                        changed
                    }
                    (Source::Tagger(ri), _) => {
                        let top = Some(results[*ri].rating.top().0);
                        let changed = next.rating != top;
                        next.rating = top;
                        changed
                    }
                    (Source::Region, _) => {
                        let items: Vec<_> = remote
                            .region
                            .expect("region result")
                            .1
                            .outcome
                            .entries
                            .iter()
                            .map(|e| e.item.clone())
                            .collect();
                        let changed = next.items != items;
                        next.items = items;
                        changed
                    }
                    (Source::Description, _) => {
                        let d = remote.description.expect("description result").1;
                        let changed = next.nl.as_deref() != Some(d.nl.as_str());
                        if changed {
                            next.nl = Some(d.nl.clone());
                            next.nl_links = d.links.clone();
                        }
                        changed
                    }
                };
                if changed {
                    changed_kinds.push((*src, *kind));
                }
            }
            // tags 替换后，条目中不再属于 tags 的关联词条一并去掉；链接按写入后的 tags 与 items 级联
            let tag_set: HashSet<String> = next.tags.iter().cloned().collect();
            for it in &mut next.items {
                it.terms.retain(|t| tag_set.contains(t));
            }
            next.nl_links = cascade_links(&next.nl_links, &next.tags, &next.items);
            // 自动填充的新词条按写入 tags 的提供方（模型）的参考词库取分类；没有 tagger 的改动时不会新建词条
            let tagger_changed = changed_kinds
                .iter()
                .find(|(s, k)| matches!(s, Source::Tagger(_)) && *k == ProposalKind::Tags)
                .or_else(|| {
                    changed_kinds
                        .iter()
                        .find(|(s, _)| matches!(s, Source::Tagger(_)))
                });
            let fallback;
            let resolver = match tagger_changed {
                Some((Source::Tagger(ri), _)) => &resolvers[*ri],
                _ => {
                    fallback = Resolver::human(tx.as_mut())?;
                    &fallback
                }
            };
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
                    for (src, kind) in &changed_kinds {
                        let mut entries = entries_of(*src, *kind, &content);
                        for e in &mut entries {
                            e.resolution = EntryResolution::Applied;
                        }
                        let proposal = Proposal {
                            id: ProposalId(self.ports.ids.ulid()),
                            asset_id: asset.clone(),
                            provider: provider_of(*src).to_string(),
                            provider_version: version_of(*src),
                            params_hash: hash_of(*src, *kind),
                            kind: *kind,
                            payload_json: payload_of(*src, *kind, &prepared.content),
                            entries,
                            base_revision: current.revision,
                            status: ProposalStatus::Applied,
                            created_at: now,
                            closed_at: Some(now),
                        };
                        tx.insert_proposal(&proposal)?;
                        applied.push(proposal.id);
                        written.push((*src, proposal.id));
                    }
                    let actor = provider_of(changed_kinds[0].0).to_string();
                    let written = BaselineCommitter::write(
                        tx.as_mut(),
                        &current,
                        &prepared,
                        &actor,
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
        for (src, kind) in &proposals {
            let mut entries = entries_of(*src, *kind, &base);
            let provider = provider_of(*src);
            let version = version_of(*src);
            let hash = hash_of(*src, *kind);
            let latest = tx.latest_proposal(asset, provider, *kind)?;
            let same_run = latest
                .as_ref()
                .is_some_and(|l| l.provider_version == version && l.params_hash == hash);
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
                // 没有分歧时不计数：分歧只在产生 tags 提议时计 1
                if !(*src == Source::Description && *kind == ProposalKind::Tags) {
                    counts.unchanged += 1;
                }
                continue;
            }
            let id = ProposalId(self.ports.ids.ulid());
            tx.insert_proposal(&Proposal {
                id,
                asset_id: asset.clone(),
                provider: provider.to_string(),
                provider_version: version,
                params_hash: hash,
                kind: *kind,
                payload_json: payload_of(*src, *kind, &base),
                entries,
                base_revision,
                status: ProposalStatus::Pending,
                created_at: now,
                closed_at: None,
            })?;
            written.push((*src, id));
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
        let report = Step::Continue(StepReport {
            asset: changed.then(|| asset.clone()),
            collections_changed: false,
            baseline: new_revision.map(|r| (asset.clone(), r)),
            proposals: proposals_changed.then(|| asset.clone()),
            terms_changed: counts.new_terms > 0,
            library_changed: changed,
            issues_changed: issues.changed,
            // 自动填充可以覆盖 open 批次中未保护的草稿成员：修订改变后它不再有升级资格，批次的计数不变
            ..StepReport::default()
        });
        Ok((report, written))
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
