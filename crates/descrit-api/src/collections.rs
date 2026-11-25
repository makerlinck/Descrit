//! 集合：列表、创建、修改、删除、成员。

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use descrit_app::CollectionChange;
use descrit_domain::{AssetFilter, CollectionId, CollectionKind};
use descrit_query::CollectionView;
use serde::{Deserialize, Deserializer, Serialize};

use crate::assets::{CountResult, SelectionRequest};
use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, ulid};
use crate::{ApiState, blocking};

#[derive(Serialize)]
pub struct CollectionList {
    items: Vec<CollectionView>,
}

fn collection_id(raw: &str) -> ApiResult<CollectionId> {
    ulid(raw, CollectionId::parse, "collection")
}

fn view(s: &ApiState, id: CollectionId) -> ApiResult<Json<CollectionView>> {
    s.queries
        .collection(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("collection {id}")))
}

pub async fn list(State(s): State<ApiState>) -> ApiResult<Json<CollectionList>> {
    blocking(move || {
        Ok(Json(CollectionList {
            items: s.queries.collections()?,
        }))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectionCreate {
    name: String,
    kind: CollectionKind,
    #[serde(default)]
    parent_id: Option<CollectionId>,
    #[serde(default)]
    filter: Option<AssetFilter>,
}

pub async fn create(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<CollectionCreate>,
) -> ApiResult<(StatusCode, Json<CollectionView>)> {
    blocking(move || {
        let id = s
            .app
            .create_collection(body.name, body.kind, body.parent_id, body.filter)?;
        Ok((StatusCode::CREATED, view(&s, id)?))
    })
    .await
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
pub struct CollectionPatch {
    #[serde(default)]
    name: Option<String>,
    /// 显式为 null 表示移到根级；不提供表示不修改
    #[serde(default, deserialize_with = "present")]
    parent_id: Option<Option<CollectionId>>,
    #[serde(default)]
    filter: Option<AssetFilter>,
}

pub async fn update(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<CollectionPatch>,
) -> ApiResult<Json<CollectionView>> {
    let id = collection_id(&raw)?;
    if body.name.is_none() && body.parent_id.is_none() && body.filter.is_none() {
        return Err(ApiError::invalid("patch must contain at least one field"));
    }
    blocking(move || {
        let change = CollectionChange {
            name: body.name,
            parent_id: body.parent_id,
            filter: body.filter,
        };
        s.app.update_collection(id, change)?;
        view(&s, id)
    })
    .await
}

pub async fn remove(State(s): State<ApiState>, PathParam(raw): PathParam) -> ApiResult<StatusCode> {
    let id = collection_id(&raw)?;
    blocking(move || {
        s.app.delete_collection(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub async fn add_members(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<SelectionRequest>,
) -> ApiResult<Json<CountResult>> {
    let id = collection_id(&raw)?;
    blocking(move || {
        let ids = body.selection.resolve(&s)?;
        Ok(Json(CountResult {
            count: s.app.add_collection_members(id, &ids)?,
        }))
    })
    .await
}

pub async fn remove_members(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<SelectionRequest>,
) -> ApiResult<Json<CountResult>> {
    let id = collection_id(&raw)?;
    blocking(move || {
        let ids = body.selection.resolve(&s)?;
        Ok(Json(CountResult {
            count: s.app.remove_collection_members(id, &ids)?,
        }))
    })
    .await
}
