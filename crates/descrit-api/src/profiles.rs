//! 编译配置（契约 `/api/profiles*`）：列表、新建、预设、详情、改名、删除、版本。

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_domain::ProfileId;
use descrit_domain::compile::profile_presets;
use descrit_query::{ProfileList, ProfileVersionPage, ProfileVersionView, ProfileView};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, PathParams2, query_pairs, revision, ulid};
use crate::{ApiState, blocking};

pub(crate) fn profile_id(raw: &str) -> ApiResult<ProfileId> {
    ulid(raw, ProfileId::parse, "profile")
}

fn view(s: &ApiState, id: ProfileId) -> ApiResult<Json<ProfileView>> {
    s.queries
        .profile(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("profile {id}")))
}

pub async fn list(State(s): State<ApiState>) -> ApiResult<Json<ProfileList>> {
    blocking(move || Ok(Json(s.queries.profiles()?))).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    name: String,
    config: Value,
}

pub async fn create(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<CreateBody>,
) -> ApiResult<(StatusCode, Json<ProfileView>)> {
    blocking(move || {
        let id = s.app.create_profile(&body.name, &body.config)?;
        Ok((StatusCode::CREATED, view(&s, id)?))
    })
    .await
}

#[derive(Serialize)]
pub struct Preset {
    preset_id: &'static str,
    name: &'static str,
    config: Value,
}

#[derive(Serialize)]
pub struct PresetList {
    items: Vec<Preset>,
}

pub async fn presets() -> ApiResult<Json<PresetList>> {
    Ok(Json(PresetList {
        items: profile_presets()
            .into_iter()
            .map(|p| Preset {
                preset_id: p.preset_id,
                name: p.name,
                config: p.config.to_value(),
            })
            .collect(),
    }))
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<ProfileView>> {
    let id = profile_id(&raw)?;
    blocking(move || view(&s, id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBody {
    name: String,
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<PatchBody>,
) -> ApiResult<Json<ProfileView>> {
    let id = profile_id(&raw)?;
    blocking(move || {
        s.app.rename_profile(id, &body.name)?;
        view(&s, id)
    })
    .await
}

pub async fn delete_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<StatusCode> {
    let id = profile_id(&raw)?;
    blocking(move || {
        s.app.delete_profile(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub(crate) fn limit(v: &str) -> ApiResult<u32> {
    v.parse::<u32>()
        .map_err(|_| ApiError::invalid(format!("invalid limit {v}")))
}

pub async fn versions(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ProfileVersionPage>> {
    let id = profile_id(&raw)?;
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
            .profile_versions(id, lim, cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("profile {id}")))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionBody {
    config: Value,
    expected_version: u32,
}

pub async fn save_version(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<VersionBody>,
) -> ApiResult<(StatusCode, Json<ProfileView>)> {
    let id = profile_id(&raw)?;
    if body.expected_version == 0 {
        return Err(ApiError::invalid("expected_version must be >= 1"));
    }
    blocking(move || {
        let created = s
            .app
            .save_profile_version(id, &body.config, body.expected_version)?;
        let status = if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        };
        Ok((status, view(&s, id)?))
    })
    .await
}

pub async fn version(
    State(s): State<ApiState>,
    PathParams2(raw, v): PathParams2,
) -> ApiResult<Json<ProfileVersionView>> {
    let id = profile_id(&raw)?;
    let v =
        u32::try_from(revision(&v)?).map_err(|_| ApiError::not_found(format!("version {v}")))?;
    blocking(move || {
        s.queries
            .profile_version(id, v)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("profile {id} version {v}")))
    })
    .await
}
