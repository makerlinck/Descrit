//! 提示词预设：用途（内置预设与输出约定）、预设的列表与读取、新建、改名、删除与保存新版本。

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::{PromptPresetSummary, PromptPresetView};
use descrit_domain::Timestamp;
use descrit_domain::prompt::{PresetId, PromptPurpose, PromptVersion};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, query_pairs};
use crate::{ApiState, blocking};

#[derive(Serialize)]
pub struct List<T> {
    items: Vec<T>,
}

/// 契约 `PromptPurposeInfo`。
#[derive(Serialize)]
pub struct PurposeView {
    purpose: PromptPurpose,
    builtin_preset: PresetId,
    prompt_version: &'static str,
    output_contract: &'static str,
}

/// 契约 `PromptVersionSummary`。
#[derive(Serialize)]
pub struct VersionSummaryView {
    version: u32,
    sha256: String,
    created_at: Option<Timestamp>,
}

/// 契约 `PromptVersion`。
#[derive(Serialize)]
pub struct VersionView {
    version: u32,
    body: String,
    sha256: String,
    created_at: Option<Timestamp>,
}

impl From<PromptVersion> for VersionView {
    fn from(v: PromptVersion) -> Self {
        Self {
            version: v.version,
            body: v.body,
            sha256: v.sha256,
            created_at: v.created_at,
        }
    }
}

/// 契约 `PromptPresetSummary`。
#[derive(Serialize)]
pub struct PresetSummaryView {
    preset_id: PresetId,
    purpose: PromptPurpose,
    name: String,
    builtin: bool,
    latest: VersionSummaryView,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl From<PromptPresetSummary> for PresetSummaryView {
    fn from(p: PromptPresetSummary) -> Self {
        Self {
            preset_id: p.preset_id,
            purpose: p.purpose,
            name: p.name,
            builtin: p.builtin,
            latest: VersionSummaryView {
                version: p.latest.version,
                sha256: p.latest.sha256,
                created_at: p.latest.created_at,
            },
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

/// 契约 `PromptPreset`。
#[derive(Serialize)]
pub struct PresetView {
    preset_id: PresetId,
    purpose: PromptPurpose,
    name: String,
    builtin: bool,
    versions: Vec<VersionView>,
    created_at: Option<Timestamp>,
    updated_at: Option<Timestamp>,
}

impl From<PromptPresetView> for PresetView {
    fn from(p: PromptPresetView) -> Self {
        Self {
            preset_id: p.preset_id,
            purpose: p.purpose,
            name: p.name,
            builtin: p.builtin,
            versions: p.versions.into_iter().map(VersionView::from).collect(),
            created_at: p.created_at,
            updated_at: p.updated_at,
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    purpose: PromptPurpose,
    name: String,
    body: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PatchBody {
    name: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct VersionBody {
    body: String,
}

pub async fn purposes() -> Json<List<PurposeView>> {
    Json(List {
        items: PromptPurpose::ALL
            .into_iter()
            .map(|p| PurposeView {
                purpose: p,
                builtin_preset: p.builtin(),
                prompt_version: p.prompt_version(),
                output_contract: p.output_contract(),
            })
            .collect(),
    })
}

/// `PATCH`、`DELETE /api/prompts/purposes`：不存在这样的预设（404）。
pub async fn not_a_preset() -> ApiError {
    ApiError::not_found("prompt preset purposes does not exist")
}

pub async fn list(
    State(s): State<ApiState>,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<List<PresetSummaryView>>> {
    let mut purpose = None;
    for (k, v) in query_pairs(query.as_deref())? {
        if k == "purpose" {
            purpose = Some(
                PromptPurpose::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("unknown prompt purpose {v}")))?,
            );
        }
    }
    blocking(move || {
        Ok(Json(List {
            items: s
                .app
                .prompt_presets(purpose)?
                .into_iter()
                .map(PresetSummaryView::from)
                .collect(),
        }))
    })
    .await
}

pub async fn create(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<CreateBody>,
) -> ApiResult<(StatusCode, Json<PresetView>)> {
    blocking(move || {
        let view = s
            .app
            .create_prompt_preset(body.purpose, &body.name, &body.body)?;
        Ok((StatusCode::CREATED, Json(view.into())))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(id): PathParam,
) -> ApiResult<Json<PresetView>> {
    blocking(move || Ok(Json(s.app.prompt_preset(&id)?.into()))).await
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(id): PathParam,
    ApiJson(body): ApiJson<PatchBody>,
) -> ApiResult<Json<PresetView>> {
    blocking(move || Ok(Json(s.app.rename_prompt_preset(&id, &body.name)?.into()))).await
}

pub async fn delete_one(
    State(s): State<ApiState>,
    PathParam(id): PathParam,
) -> ApiResult<StatusCode> {
    blocking(move || {
        s.app.delete_prompt_preset(&id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub async fn save_version(
    State(s): State<ApiState>,
    PathParam(id): PathParam,
    ApiJson(body): ApiJson<VersionBody>,
) -> ApiResult<(StatusCode, Json<PresetView>)> {
    blocking(move || {
        let (view, created) = s.app.save_prompt_version(&id, &body.body)?;
        let status = if created {
            StatusCode::CREATED
        } else {
            StatusCode::OK
        };
        Ok((status, Json(view.into())))
    })
    .await
}
