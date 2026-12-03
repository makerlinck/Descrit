//! 标注：提供方、运行标注任务；模型注册表、重新扫描、测试推理；自动填充来源设置。

use std::collections::HashMap;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use descrit_app::{
    AnnotateRequest, AnnotatorRun, AutofillPatch, DescriptionRunRequest, ManifestSource,
    ModelRegistry, NlGatePatch, PromptRefRequest, RegionRunRequest, RunRequest, SettingsPatch,
    TagCategory, catalog_items,
};
use descrit_domain::{
    AssetId, ExecutionProvider, JobId, ModelProblem, PROVIDER_WD14, ProposalKind, Rating,
    RatingScores, RegionQueryKind, RemoteProviderProblem, VocabularyId,
};
use descrit_query::{JobView, SettingsView};
use serde::{Deserialize, Deserializer, Serialize};

use crate::assets::Selection;
use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, model_id};
use crate::{ApiState, blocking};

#[derive(Serialize)]
pub struct AnnotatorView {
    provider: String,
    kinds: Vec<ProposalKind>,
    available: bool,
    problem: Option<RemoteProviderProblem>,
    model: Option<String>,
}

#[derive(Serialize)]
pub struct AnnotatorList {
    items: Vec<AnnotatorView>,
}

pub async fn annotators(State(s): State<ApiState>) -> ApiResult<Json<AnnotatorList>> {
    blocking(move || {
        Ok(Json(AnnotatorList {
            items: s
                .app
                .annotators()?
                .into_iter()
                .map(|a| AnnotatorView {
                    provider: a.provider,
                    kinds: a.kinds,
                    available: a.available,
                    problem: a.problem,
                    model: a.model,
                })
                .collect(),
        }))
    })
    .await
}

/// 契约 `AnnotatorRun`（按 `type` 区分）。
#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "snake_case", deny_unknown_fields)]
pub enum RunBody {
    Tagger {
        provider: String,
        model_id: String,
        #[serde(default)]
        kinds: Option<Vec<ProposalKind>>,
        #[serde(default)]
        general_threshold: Option<f64>,
        #[serde(default)]
        character_threshold: Option<f64>,
    },
    Region {
        provider: String,
        #[serde(default)]
        queries: Option<RegionQueriesBody>,
        #[serde(default)]
        max_boxes_per_query: Option<u32>,
        #[serde(default)]
        merge_related: Option<bool>,
        #[serde(default)]
        overlap_iou: Option<f64>,
    },
    Description {
        provider: String,
        #[serde(default)]
        references: Option<ReferencesBody>,
        #[serde(default)]
        max_reference_terms: Option<u32>,
        #[serde(default)]
        prompt: Option<PromptRefBody>,
    },
}

/// 契约 `PromptRef`（预设与版本是否存在由用例校验）。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PromptRefBody {
    preset: String,
    #[serde(default)]
    version: Option<i64>,
}

/// 契约 `RegionRun.queries`。
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct RegionQueriesBody {
    #[serde(default)]
    localizable_terms: Option<bool>,
    #[serde(default)]
    custom: Option<Vec<String>>,
    #[serde(default)]
    fixed: Option<Vec<RegionQueryKind>>,
}

/// 契约 `DescriptionRun.references`。
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ReferencesBody {
    #[serde(default)]
    character: Option<bool>,
    #[serde(default)]
    localizable: Option<bool>,
    #[serde(default)]
    other_general: Option<bool>,
    #[serde(default)]
    regions: Option<bool>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AnnotateBody {
    selection: Selection,
    runs: Vec<RunBody>,
}

fn run_request(r: RunBody) -> AnnotatorRun {
    match r {
        RunBody::Tagger {
            provider,
            model_id,
            kinds,
            general_threshold,
            character_threshold,
        } => AnnotatorRun::Tagger(RunRequest {
            provider,
            model_id,
            kinds,
            general_threshold,
            character_threshold,
        }),
        RunBody::Region {
            provider,
            queries,
            max_boxes_per_query,
            merge_related,
            overlap_iou,
        } => {
            let q = queries.unwrap_or_default();
            AnnotatorRun::Region(RegionRunRequest {
                provider,
                localizable_terms: q.localizable_terms,
                custom: q.custom,
                fixed: q.fixed,
                max_boxes_per_query,
                merge_related,
                overlap_iou,
            })
        }
        RunBody::Description {
            provider,
            references,
            max_reference_terms,
            prompt,
        } => {
            let r = references.unwrap_or_default();
            AnnotatorRun::Description(DescriptionRunRequest {
                provider,
                character: r.character,
                localizable: r.localizable,
                other_general: r.other_general,
                regions: r.regions,
                max_reference_terms,
                prompt: prompt.map(|p| PromptRefRequest {
                    preset: p.preset,
                    version: p.version,
                }),
            })
        }
    }
}

pub async fn annotate(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<AnnotateBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    blocking(move || {
        let assets = body.selection.resolve(&s)?;
        let runs = body.runs.into_iter().map(run_request).collect();
        let id = s.app.annotate(AnnotateRequest { assets, runs })?;
        Ok((StatusCode::ACCEPTED, crate::jobs::view(&s, id)?))
    })
    .await
}

// ---------- 模型 ----------

#[derive(Serialize)]
struct RuntimeView {
    status: &'static str,
    problem: Option<ModelProblem>,
    version: Option<String>,
    library_path: Option<String>,
    origin: Option<&'static str>,
    verified: bool,
    execution_providers: Vec<ExecutionProvider>,
    active: Option<ExecutionProvider>,
}

/// 契约 `CatalogItem`。
#[derive(Serialize)]
struct CatalogItemView {
    item_id: String,
    kind: &'static str,
    name: String,
    version: String,
    size: u64,
    license: Option<String>,
    homepage: Option<String>,
    sources: Vec<String>,
    destination: String,
    recommended: bool,
    state: &'static str,
    job_id: Option<JobId>,
}

#[derive(Serialize)]
struct ThresholdsView {
    general: f64,
    character: f64,
}

#[derive(Serialize)]
struct ModelView {
    model_id: String,
    name: String,
    task: &'static str,
    provider: &'static str,
    status: &'static str,
    problem: Option<ModelProblem>,
    manifest: &'static str,
    path: String,
    sha256: Option<String>,
    input_size: Option<u32>,
    tag_count: Option<u64>,
    thresholds: ThresholdsView,
    reference_vocabulary_id: Option<VocabularyId>,
    loaded: bool,
    license: Option<String>,
    source_url: Option<String>,
}

#[derive(Serialize)]
pub struct ModelList {
    models_dir: String,
    runtime: RuntimeView,
    items: Vec<ModelView>,
    catalog: Vec<CatalogItemView>,
}

fn status(problem: Option<ModelProblem>) -> &'static str {
    if problem.is_none() {
        "available"
    } else {
        "unavailable"
    }
}

/// `vocabularies`：模型登记成的参考词库（model_id → vocabulary_id）；`fetching`：排队中或进行中的获取任务
/// （item_id → 任务）。
fn model_list(
    registry: ModelRegistry,
    vocabularies: &HashMap<String, VocabularyId>,
    fetching: &HashMap<String, JobId>,
) -> ModelList {
    let items = registry
        .models
        .iter()
        .map(|m| {
            let problem = registry.problem(m);
            ModelView {
                model_id: m.model_id.clone(),
                name: m.name.clone(),
                task: "tagger",
                provider: PROVIDER_WD14,
                status: status(problem),
                problem,
                manifest: match m.manifest {
                    ManifestSource::File => "file",
                    ManifestSource::Inferred => "inferred",
                },
                path: m.path.clone(),
                sha256: m.sha256.clone(),
                input_size: m.input_size,
                tag_count: m.tag_count,
                thresholds: ThresholdsView {
                    general: m.thresholds.general,
                    character: m.thresholds.character,
                },
                reference_vocabulary_id: vocabularies.get(&m.model_id).copied(),
                loaded: m.loaded,
                license: m.license.clone(),
                source_url: m.source_url.clone(),
            }
        })
        .collect();
    let catalog = catalog_items(&registry.catalog, fetching)
        .into_iter()
        .map(|c| CatalogItemView {
            item_id: c.entry.item_id,
            kind: c.entry.kind.as_str(),
            name: c.entry.name,
            version: c.entry.version,
            size: c.entry.size,
            license: c.entry.license,
            homepage: c.entry.homepage,
            sources: c.entry.sources,
            destination: c.entry.destination,
            recommended: c.entry.recommended,
            state: c.state.as_str(),
            job_id: c.job_id,
        })
        .collect();
    let runtime = registry.runtime;
    ModelList {
        models_dir: registry.models_dir,
        runtime: RuntimeView {
            status: status(runtime.problem),
            problem: runtime.problem,
            version: runtime.version,
            library_path: runtime.library_path,
            origin: runtime.origin.map(|o| o.as_str()),
            verified: runtime.verified,
            execution_providers: runtime.execution_providers,
            active: runtime.active,
        },
        items,
        catalog,
    }
}

pub async fn models(State(s): State<ApiState>) -> ApiResult<Json<ModelList>> {
    blocking(move || {
        let vocabularies = s.queries.model_vocabularies()?;
        let fetching = s.queries.active_fetches()?;
        Ok(Json(model_list(
            s.app.model_registry(),
            &vocabularies,
            &fetching,
        )))
    })
    .await
}

pub async fn rescan(State(s): State<ApiState>) -> ApiResult<Json<ModelList>> {
    blocking(move || {
        let registry = s.app.rescan_models()?;
        let vocabularies = s.queries.model_vocabularies()?;
        let fetching = s.queries.active_fetches()?;
        Ok(Json(model_list(registry, &vocabularies, &fetching)))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchBody {
    #[serde(default)]
    source: Option<String>,
}

/// 获取运行库或模型（契约 `fetchCatalogItem`）：202 与新建的 fetch 任务。
pub async fn fetch(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<FetchBody>,
) -> ApiResult<(StatusCode, Json<JobView>)> {
    // item_id 的格式同 model_id（契约 `CatalogItemId`），不符合时 404
    let item_id = model_id(&raw)?;
    blocking(move || {
        let id = s.app.fetch_catalog_item(&item_id, body.source.as_deref())?;
        Ok((StatusCode::ACCEPTED, crate::jobs::view(&s, id)?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelTestRequest {
    #[serde(default)]
    asset_id: Option<AssetId>,
}

#[derive(Serialize)]
struct TestTag {
    name: String,
    category: &'static str,
    confidence: f64,
}

#[derive(Serialize)]
struct TestRating {
    value: Rating,
    scores: RatingScores,
}

#[derive(Serialize)]
pub struct ModelTestResult {
    execution_provider: ExecutionProvider,
    load_ms: f64,
    run_ms: f64,
    tags: Vec<TestTag>,
    rating: TestRating,
}

pub async fn test_model(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<ModelTestRequest>,
) -> ApiResult<Json<ModelTestResult>> {
    let id = model_id(&raw)?;
    blocking(move || {
        let t = s.app.test_model(&id, body.asset_id.as_ref())?;
        Ok(Json(ModelTestResult {
            execution_provider: t.execution_provider,
            load_ms: t.load_ms,
            run_ms: t.run_ms,
            tags: t
                .tags
                .into_iter()
                .map(|tag| TestTag {
                    name: tag.name,
                    category: match tag.category {
                        TagCategory::General => "general",
                        TagCategory::Character => "character",
                    },
                    confidence: tag.confidence,
                })
                .collect(),
            rating: TestRating {
                value: t.rating,
                scores: t.scores,
            },
        }))
    })
    .await
}

// ---------- 设置 ----------

pub async fn get_settings(State(s): State<ApiState>) -> ApiResult<Json<SettingsView>> {
    blocking(move || Ok(Json(s.queries.settings()?))).await
}

/// 区分「未提供」与「显式为 null」。
fn present<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AutofillPatchBody {
    #[serde(default, deserialize_with = "present")]
    tags: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    rating: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    nl: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    items: Option<Option<String>>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NlGatePatchBody {
    #[serde(default)]
    min_chars: Option<i64>,
    #[serde(default)]
    max_chars: Option<i64>,
    #[serde(default)]
    max_unaligned_ratio: Option<f64>,
    #[serde(default)]
    min_reference_coverage: Option<f64>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SettingsPatchBody {
    #[serde(default)]
    autofill: Option<AutofillPatchBody>,
    #[serde(default)]
    nl_gate: Option<NlGatePatchBody>,
}

/// 门槛的字数：负数或过大时 400（范围由 `NlGateSettings::validate` 检查）。
fn gate_chars(v: Option<i64>, field: &str) -> ApiResult<Option<u32>> {
    v.map(|v| {
        u32::try_from(v)
            .map_err(|_| ApiError::invalid_at(format!("nl_gate.{field}"), "out of range"))
    })
    .transpose()
}

pub async fn patch_settings(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<SettingsPatchBody>,
) -> ApiResult<Json<SettingsView>> {
    if body.autofill.is_none() && body.nl_gate.is_none() {
        return Err(ApiError::invalid("patch must contain at least one field"));
    }
    let autofill = match body.autofill {
        Some(a) => {
            if a.tags.is_none() && a.rating.is_none() && a.nl.is_none() && a.items.is_none() {
                return Err(ApiError::invalid_at(
                    "autofill",
                    "patch must contain at least one field",
                ));
            }
            Some(AutofillPatch {
                tags: a.tags,
                rating: a.rating,
                nl: a.nl,
                items: a.items,
            })
        }
        None => None,
    };
    let nl_gate = match body.nl_gate {
        Some(g) => {
            if g.min_chars.is_none()
                && g.max_chars.is_none()
                && g.max_unaligned_ratio.is_none()
                && g.min_reference_coverage.is_none()
            {
                return Err(ApiError::invalid_at(
                    "nl_gate",
                    "patch must contain at least one field",
                ));
            }
            Some(NlGatePatch {
                min_chars: gate_chars(g.min_chars, "min_chars")?,
                max_chars: gate_chars(g.max_chars, "max_chars")?,
                max_unaligned_ratio: g.max_unaligned_ratio,
                min_reference_coverage: g.min_reference_coverage,
            })
        }
        None => None,
    };
    blocking(move || {
        let settings = s.app.update_settings(SettingsPatch { autofill, nl_gate })?;
        Ok(Json(SettingsView {
            autofill: settings.autofill,
            nl_gate: settings.nl_gate,
        }))
    })
    .await
}
