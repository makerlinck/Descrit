//! 资源：查询、详情、标题、回收站。

use std::collections::HashSet;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use descrit_domain::{AssetFilter, AssetId, MAX_SELECTION_IDS};
use descrit_query::{AssetDetail, AssetPage, AssetQuery, JobView, LibraryStats};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, asset_id};
use crate::{ApiState, blocking};

pub async fn stats(State(s): State<ApiState>) -> ApiResult<Json<LibraryStats>> {
    blocking(move || Ok(Json(s.queries.library_stats()?))).await
}

pub async fn query(
    State(s): State<ApiState>,
    ApiJson(q): ApiJson<AssetQuery>,
) -> ApiResult<Json<AssetPage>> {
    blocking(move || Ok(Json(s.queries.query_assets(&q)?))).await
}

pub(crate) fn detail(s: &ApiState, id: &AssetId) -> ApiResult<Json<AssetDetail>> {
    s.queries
        .asset(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("asset {id}")))
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<AssetDetail>> {
    let id = asset_id(&raw)?;
    blocking(move || detail(&s, &id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AssetPatch {
    title: String,
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<AssetPatch>,
) -> ApiResult<Json<AssetDetail>> {
    let id = asset_id(&raw)?;
    blocking(move || {
        s.app.set_asset_title(&id, &body.title)?;
        detail(&s, &id)
    })
    .await
}

/// 契约 `Selection`：显式列表，或当前筛选结果（可排除个别资源）。
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Selection {
    Ids {
        ids: Vec<AssetId>,
    },
    Filter {
        filter: Box<AssetFilter>,
        #[serde(default)]
        except: Vec<AssetId>,
    },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionRequest {
    pub selection: Selection,
}

fn check_unique(ids: &[AssetId], what: &str) -> ApiResult<()> {
    if ids.len() > MAX_SELECTION_IDS {
        return Err(ApiError::invalid(format!(
            "{what} must have at most {MAX_SELECTION_IDS} items"
        )));
    }
    let mut seen = HashSet::with_capacity(ids.len());
    if !ids.iter().all(|id| seen.insert(id)) {
        return Err(ApiError::invalid(format!(
            "{what} must not contain duplicates"
        )));
    }
    Ok(())
}

impl Selection {
    /// 校验并在服务端展开为资源列表（filter 形式按当前数据展开，排除 except）。
    pub fn resolve(self, s: &ApiState) -> ApiResult<Vec<AssetId>> {
        match self {
            Selection::Ids { ids } => {
                if ids.is_empty() {
                    return Err(ApiError::invalid("selection.ids must not be empty"));
                }
                check_unique(&ids, "selection.ids")?;
                Ok(ids)
            }
            Selection::Filter { filter, except } => {
                check_unique(&except, "selection.except")?;
                Ok(s.queries.select_asset_ids(&filter, &except)?)
            }
        }
    }
}

#[derive(Serialize)]
pub struct CountResult {
    pub count: u64,
}

pub async fn trash(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<SelectionRequest>,
) -> ApiResult<Json<CountResult>> {
    blocking(move || {
        let ids = body.selection.resolve(&s)?;
        Ok(Json(CountResult {
            count: s.app.trash_assets(&ids)?,
        }))
    })
    .await
}

pub async fn restore(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<SelectionRequest>,
) -> ApiResult<Json<CountResult>> {
    blocking(move || {
        let ids = body.selection.resolve(&s)?;
        Ok(Json(CountResult {
            count: s.app.restore_assets(&ids)?,
        }))
    })
    .await
}

pub async fn empty_trash(State(s): State<ApiState>) -> ApiResult<(StatusCode, Json<JobView>)> {
    blocking(move || {
        let id = s.app.empty_trash()?;
        Ok((StatusCode::ACCEPTED, crate::jobs::view(&s, id)?))
    })
    .await
}
