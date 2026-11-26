//! 数据集与目标（契约 `/api/datasets*`、`/api/targets/{target_id}`）：列表、新建、详情、修改、删除、成员、漏斗、
//! 目标、预览。

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::{DatasetPatch, PreviewRequest, PreviewSource, TargetCreate, TargetPatch};
use descrit_domain::compile::{Bindings, CompileTrace};
use descrit_domain::{
    AssetId, DatasetId, DatasetStatus, ExportSpec, ProfileId, SkipCounts, TargetId, WarningCounts,
};
use descrit_query::{DatasetFunnel, DatasetPage, DatasetView, TargetView};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::assets::{CountResult, Selection, SelectionRequest};
use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, present, query_pairs, ulid};
use crate::profiles::limit;
use crate::{ApiState, blocking};

pub(crate) fn dataset_id(raw: &str) -> ApiResult<DatasetId> {
    ulid(raw, DatasetId::parse, "dataset")
}

pub(crate) fn target_id(raw: &str) -> ApiResult<TargetId> {
    ulid(raw, TargetId::parse, "target")
}

fn view(s: &ApiState, id: DatasetId) -> ApiResult<Json<DatasetView>> {
    s.queries
        .dataset(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("dataset {id}")))
}

fn target_view(s: &ApiState, id: TargetId) -> ApiResult<Json<TargetView>> {
    s.queries
        .target(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("target {id}")))
}

pub async fn list(
    State(s): State<ApiState>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Json<DatasetPage>> {
    let mut statuses = Vec::new();
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(raw.as_deref())? {
        match k.as_str() {
            "status" => statuses.push(
                DatasetStatus::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid status {v}")))?,
            ),
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || {
        Ok(Json(s.queries.datasets(
            &statuses,
            lim,
            cursor.as_deref(),
        )?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    name: String,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    selection: Option<Selection>,
}

pub async fn create(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<CreateBody>,
) -> ApiResult<(StatusCode, Json<DatasetView>)> {
    blocking(move || {
        let assets = match body.selection {
            Some(sel) => sel.resolve(&s)?,
            None => Vec::new(),
        };
        let id = s
            .app
            .create_dataset(&body.name, body.description, &assets)?;
        Ok((StatusCode::CREATED, view(&s, id)?))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<DatasetView>> {
    let id = dataset_id(&raw)?;
    blocking(move || view(&s, id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "present")]
    description: Option<Option<String>>,
    #[serde(default)]
    status: Option<DatasetStatus>,
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<PatchBody>,
) -> ApiResult<Json<DatasetView>> {
    let id = dataset_id(&raw)?;
    if body.name.is_none() && body.description.is_none() && body.status.is_none() {
        return Err(ApiError::invalid("at least one field is required"));
    }
    blocking(move || {
        s.app.patch_dataset(
            id,
            DatasetPatch {
                name: body.name,
                description: body.description,
                status: body.status,
            },
        )?;
        view(&s, id)
    })
    .await
}

pub async fn delete_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<StatusCode> {
    let id = dataset_id(&raw)?;
    blocking(move || {
        s.app.delete_dataset(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub async fn add_members(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<SelectionRequest>,
) -> ApiResult<Json<CountResult>> {
    let id = dataset_id(&raw)?;
    blocking(move || {
        let ids = body.selection.resolve(&s)?;
        Ok(Json(CountResult {
            count: s.app.add_dataset_members(id, &ids)?,
        }))
    })
    .await
}

pub async fn remove_members(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<SelectionRequest>,
) -> ApiResult<Json<CountResult>> {
    let id = dataset_id(&raw)?;
    blocking(move || {
        let ids = body.selection.resolve(&s)?;
        Ok(Json(CountResult {
            count: s.app.remove_dataset_members(id, &ids)?,
        }))
    })
    .await
}

pub async fn funnel(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<DatasetFunnel>> {
    let id = dataset_id(&raw)?;
    blocking(move || {
        s.queries
            .dataset_funnel(id)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("dataset {id}")))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetCreateBody {
    name: String,
    profile_id: ProfileId,
    #[serde(default)]
    profile_version: Option<u32>,
    #[serde(default)]
    bindings: Option<Bindings>,
    #[serde(default)]
    export: Option<ExportSpec>,
}

fn positive(v: Option<u32>, what: &str) -> ApiResult<()> {
    if v == Some(0) {
        return Err(ApiError::invalid(format!("{what} must be >= 1")));
    }
    Ok(())
}

pub async fn create_target(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<TargetCreateBody>,
) -> ApiResult<(StatusCode, Json<TargetView>)> {
    let id = dataset_id(&raw)?;
    positive(body.profile_version, "profile_version")?;
    blocking(move || {
        let t = s.app.create_target(
            id,
            TargetCreate {
                name: body.name,
                profile_id: body.profile_id,
                profile_version: body.profile_version,
                bindings: body.bindings.unwrap_or_default(),
                export: body.export.unwrap_or_default(),
            },
        )?;
        Ok((StatusCode::CREATED, target_view(&s, t)?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TargetPatchBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    profile_id: Option<ProfileId>,
    #[serde(default, deserialize_with = "present")]
    profile_version: Option<Option<u32>>,
    #[serde(default)]
    bindings: Option<Bindings>,
    #[serde(default)]
    export: Option<ExportSpec>,
}

pub async fn patch_target(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<TargetPatchBody>,
) -> ApiResult<Json<TargetView>> {
    let id = target_id(&raw)?;
    if body.name.is_none()
        && body.profile_id.is_none()
        && body.profile_version.is_none()
        && body.bindings.is_none()
        && body.export.is_none()
    {
        return Err(ApiError::invalid("at least one field is required"));
    }
    positive(body.profile_version.flatten(), "profile_version")?;
    blocking(move || {
        s.app.patch_target(
            id,
            TargetPatch {
                name: body.name,
                profile_id: body.profile_id,
                profile_version: body.profile_version,
                bindings: body.bindings,
                export: body.export,
            },
        )?;
        target_view(&s, id)
    })
    .await
}

pub async fn delete_target(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<StatusCode> {
    let id = target_id(&raw)?;
    blocking(move || {
        s.app.delete_target(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewProfile {
    config: Value,
    #[serde(default)]
    bindings: Option<Bindings>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewBody {
    #[serde(default)]
    target_id: Option<TargetId>,
    #[serde(default)]
    profile: Option<PreviewProfile>,
    #[serde(default)]
    sample_size: Option<u32>,
    #[serde(default)]
    seed: Option<String>,
    #[serde(default)]
    asset_ids: Option<Vec<AssetId>>,
}

/// 契约 `PreviewSample`。
#[derive(Serialize)]
pub struct PreviewSampleView {
    asset_id: AssetId,
    title: String,
    trace: CompileTrace,
}

/// 契约 `DatasetPreview`。
#[derive(Serialize)]
pub struct PreviewView {
    seed: String,
    sample_size: u32,
    candidates: u64,
    profile_version: Option<u32>,
    samples: Vec<PreviewSampleView>,
    skipped: SkipCounts,
    warnings: WarningCounts,
}

pub async fn preview(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<PreviewBody>,
) -> ApiResult<Json<PreviewView>> {
    let id = dataset_id(&raw)?;
    let source = match (body.target_id, body.profile) {
        (Some(t), None) => PreviewSource::Target(t),
        (None, Some(p)) => PreviewSource::Profile {
            config: p.config,
            bindings: p.bindings.unwrap_or_default(),
        },
        _ => {
            return Err(ApiError::invalid(
                "exactly one of target_id and profile must be provided",
            ));
        }
    };
    if let Some(ids) = &body.asset_ids {
        let unique: std::collections::BTreeSet<&AssetId> = ids.iter().collect();
        if ids.is_empty() || ids.len() > 200 || unique.len() != ids.len() {
            return Err(ApiError::invalid(
                "asset_ids must have 1..=200 distinct items",
            ));
        }
    }
    blocking(move || {
        let p = s.app.preview_dataset(
            id,
            PreviewRequest {
                source,
                sample_size: body.sample_size,
                seed: body.seed,
                asset_ids: body.asset_ids,
            },
        )?;
        Ok(Json(PreviewView {
            seed: p.seed,
            sample_size: p.sample_size,
            candidates: p.candidates,
            profile_version: p.profile_version,
            samples: p
                .samples
                .into_iter()
                .map(|x| PreviewSampleView {
                    asset_id: x.asset_id,
                    title: x.title,
                    trace: x.trace,
                })
                .collect(),
            skipped: p.skipped,
            warnings: p.warnings,
        }))
    })
    .await
}
