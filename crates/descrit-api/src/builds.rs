//! 构建、运行、产物、对比与修补（契约 `/api/datasets/{id}/builds`、`/api/builds*`、`/api/runs/{run_id}/outputs*`、
//! `/api/runs/{run_id}/compare`、`/api/targets/{target_id}/patches*`）。

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::BuildCreate;
use descrit_domain::{AssetId, BuildId, OutputStatus, PatchState, RunId, TargetId};
use descrit_query::{
    BuildPage, BuildView, CompareSummary, CompileRunView, MemberChangeKind, MemberChangePage,
    OutputChangeKind, OutputChangePage, OutputDetail, OutputPage, PatchPage, PatchView,
};
use serde::Deserialize;

use crate::datasets::{dataset_id, target_id};
use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, PathParams2, asset_id, present, query_pairs, ulid};
use crate::profiles::limit;
use crate::{ApiState, blocking};

pub(crate) fn build_id(raw: &str) -> ApiResult<BuildId> {
    ulid(raw, BuildId::parse, "build")
}

pub(crate) fn run_id(raw: &str) -> ApiResult<RunId> {
    ulid(raw, RunId::parse, "run")
}

fn view(s: &ApiState, id: BuildId) -> ApiResult<Json<BuildView>> {
    s.queries
        .build(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("build {id}")))
}

fn bool_param(k: &str, v: &str) -> ApiResult<bool> {
    match v {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(ApiError::invalid(format!("invalid {k} {v}"))),
    }
}

/// 查询参数中的 ULID（格式不合法时 400）。
fn ulid_param<T>(
    k: &str,
    v: &str,
    parse: fn(&str) -> Result<T, descrit_domain::IdError>,
) -> ApiResult<T> {
    parse(v).map_err(|_| ApiError::invalid(format!("invalid {k} {v}")))
}

pub async fn list(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<BuildPage>> {
    let id = dataset_id(&raw)?;
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(query.as_deref())? {
        match k.as_str() {
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || {
        s.queries
            .builds(id, lim, cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("dataset {id}")))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    #[serde(default)]
    label: Option<String>,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    target_ids: Option<Vec<TargetId>>,
    #[serde(default)]
    force: bool,
}

pub async fn create(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<CreateBody>,
) -> ApiResult<(StatusCode, Json<BuildView>)> {
    let id = dataset_id(&raw)?;
    if let Some(ids) = &body.target_ids {
        let unique: std::collections::BTreeSet<&TargetId> = ids.iter().collect();
        if ids.is_empty() || unique.len() != ids.len() {
            return Err(ApiError::invalid(
                "target_ids must have at least one item and no duplicates",
            ));
        }
    }
    blocking(move || {
        let b = s.app.create_build(
            id,
            BuildCreate {
                label: body.label,
                note: body.note,
                target_ids: body.target_ids,
                force: body.force,
            },
        )?;
        Ok((StatusCode::CREATED, view(&s, b)?))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<BuildView>> {
    let id = build_id(&raw)?;
    blocking(move || view(&s, id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBody {
    #[serde(default, deserialize_with = "present")]
    label: Option<Option<String>>,
    #[serde(default, deserialize_with = "present")]
    note: Option<Option<String>>,
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<PatchBody>,
) -> ApiResult<Json<BuildView>> {
    let id = build_id(&raw)?;
    if body.label.is_none() && body.note.is_none() {
        return Err(ApiError::invalid("at least one field is required"));
    }
    blocking(move || {
        s.app.patch_build(id, body.label, body.note)?;
        view(&s, id)
    })
    .await
}

pub async fn delete_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<StatusCode> {
    let id = build_id(&raw)?;
    blocking(move || {
        s.app.delete_build(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RunBody {
    target_id: TargetId,
    #[serde(default)]
    force: bool,
}

pub async fn create_run(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<RunBody>,
) -> ApiResult<(StatusCode, Json<CompileRunView>)> {
    let id = build_id(&raw)?;
    blocking(move || {
        let run = s.app.create_compile_run(id, body.target_id, body.force)?;
        let v = s
            .queries
            .run(run)?
            .ok_or_else(|| ApiError::internal(format!("run {run} vanished")))?;
        Ok((StatusCode::CREATED, Json(v)))
    })
    .await
}

pub async fn outputs(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<OutputPage>> {
    let id = run_id(&raw)?;
    let mut statuses = Vec::new();
    let mut patches = Vec::new();
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(query.as_deref())? {
        match k.as_str() {
            "status" => statuses.push(
                OutputStatus::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid status {v}")))?,
            ),
            "patch" => patches.push(
                PatchState::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid patch {v}")))?,
            ),
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    statuses.sort();
    statuses.dedup();
    patches.sort();
    patches.dedup();
    blocking(move || {
        s.queries
            .outputs(id, &statuses, &patches, lim, cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("run {id}")))
    })
    .await
}

pub async fn output(
    State(s): State<ApiState>,
    PathParams2(raw, asset): PathParams2,
) -> ApiResult<Json<OutputDetail>> {
    let id = run_id(&raw)?;
    let asset = asset_id(&asset)?;
    blocking(move || {
        s.queries
            .output(id, &asset)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("run {id} has no output for {asset}")))
    })
    .await
}

/// 查询串的全部键值对。
type QueryPairs = Vec<(String, String)>;

/// `against` 参数（可选的 BuildId）与全部键值对（供调用方继续解析其它参数）。
fn against_build(query: Option<&str>) -> ApiResult<(Option<BuildId>, QueryPairs)> {
    let pairs = query_pairs(query)?;
    let mut against = None;
    for (k, v) in &pairs {
        if k == "against" {
            against = Some(ulid_param("against", v, BuildId::parse)?);
        }
    }
    Ok((against, pairs))
}

pub async fn compare(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<CompareSummary>> {
    let id = build_id(&raw)?;
    let (against, _) = against_build(query.as_deref())?;
    blocking(move || {
        s.queries
            .compare_builds(id, against)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("build {id}")))
    })
    .await
}

pub async fn compare_members(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<MemberChangePage>> {
    let id = build_id(&raw)?;
    let (against, pairs) = against_build(query.as_deref())?;
    let mut kinds = Vec::new();
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in pairs {
        match k.as_str() {
            "change" => kinds.push(
                MemberChangeKind::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid change {v}")))?,
            ),
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || {
        s.queries
            .build_member_changes(id, against, &kinds, lim, cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("build {id}")))
    })
    .await
}

pub async fn compare_runs(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<OutputChangePage>> {
    let id = run_id(&raw)?;
    let mut against = None;
    let mut kinds = Vec::new();
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(query.as_deref())? {
        match k.as_str() {
            "against" => against = Some(ulid_param("against", &v, RunId::parse)?),
            "change" => kinds.push(
                OutputChangeKind::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid change {v}")))?,
            ),
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    let against = against.ok_or_else(|| ApiError::invalid("against is required"))?;
    blocking(move || {
        s.queries
            .output_changes(id, against, &kinds, lim, cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("run {id}")))
    })
    .await
}

pub async fn patches(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<PatchPage>> {
    let id = target_id(&raw)?;
    let mut stale = None;
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(query.as_deref())? {
        match k.as_str() {
            "stale" => stale = Some(bool_param("stale", &v)?),
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || {
        s.queries
            .patches(id, stale, lim, cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("target {id}")))
    })
    .await
}

fn patch_view(s: &ApiState, target: TargetId, asset: &AssetId) -> ApiResult<Json<PatchView>> {
    s.queries
        .patch(target, asset)?
        .map(Json)
        .ok_or_else(|| ApiError::internal("patch vanished"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchWriteBody {
    run_id: RunId,
    text: String,
    #[serde(default)]
    note: Option<String>,
}

pub async fn put_patch(
    State(s): State<ApiState>,
    PathParams2(raw, asset): PathParams2,
    ApiJson(body): ApiJson<PatchWriteBody>,
) -> ApiResult<Json<PatchView>> {
    let target = target_id(&raw)?;
    let asset = asset_id(&asset)?;
    blocking(move || {
        s.app
            .put_patch(target, &asset, body.run_id, &body.text, body.note)?;
        patch_view(&s, target, &asset)
    })
    .await
}

pub async fn delete_patch(
    State(s): State<ApiState>,
    PathParams2(raw, asset): PathParams2,
) -> ApiResult<StatusCode> {
    let target = target_id(&raw)?;
    let asset = asset_id(&asset)?;
    blocking(move || {
        s.app.delete_patch(target, &asset)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RebaseBody {
    run_id: RunId,
}

pub async fn rebase_patch(
    State(s): State<ApiState>,
    PathParams2(raw, asset): PathParams2,
    ApiJson(body): ApiJson<RebaseBody>,
) -> ApiResult<Json<PatchView>> {
    let target = target_id(&raw)?;
    let asset = asset_id(&asset)?;
    blocking(move || {
        s.app.rebase_patch(target, &asset, body.run_id)?;
        patch_view(&s, target, &asset)
    })
    .await
}
