//! 实体：列表、新建、详情、修改、删除。

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::{EntityCreate, EntityPatch};
use descrit_domain::{EntityId, EntityKind, TermId};
use descrit_query::{EntityPage, EntityView};
use serde::{Deserialize, Deserializer};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, query_pairs, ulid};
use crate::{ApiState, blocking};

/// `contains` 的长度上限（契约 `maxLength`）。
const MAX_CONTAINS_CHARS: usize = 120;

fn entity_view(s: &ApiState, id: EntityId) -> ApiResult<Json<EntityView>> {
    s.queries
        .entity(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("entity {id}")))
}

fn entity_id(raw: &str) -> ApiResult<EntityId> {
    ulid(raw, EntityId::parse, "entity")
}

pub async fn list(
    State(s): State<ApiState>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Json<EntityPage>> {
    let mut kinds = Vec::new();
    let mut contains = None;
    let mut limit = None;
    let mut cursor = None;
    for (k, v) in query_pairs(raw.as_deref())? {
        match k.as_str() {
            "kind" => kinds.push(
                EntityKind::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid kind {v}")))?,
            ),
            "contains" => {
                let n = v.chars().count();
                if n == 0 || n > MAX_CONTAINS_CHARS {
                    return Err(ApiError::invalid(format!(
                        "contains must be 1..={MAX_CONTAINS_CHARS} characters"
                    )));
                }
                contains = Some(v);
            }
            "limit" => {
                limit = Some(
                    v.parse::<u32>()
                        .map_err(|_| ApiError::invalid(format!("invalid limit {v}")))?,
                )
            }
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || {
        Ok(Json(s.queries.entities(
            &kinds,
            contains.as_deref(),
            limit,
            cursor.as_deref(),
        )?))
    })
    .await
}

/// 请求体中的 term_id 列表（契约 `TermId`：≥ 1；`uniqueItems` 与 `maxItems` 由用例检查，带 details.path）。
fn term_ids(raw: Vec<i64>, field: &str) -> ApiResult<Vec<TermId>> {
    if let Some(i) = raw.iter().position(|t| *t < 1) {
        return Err(ApiError::invalid_at(
            format!("{field}[{i}]"),
            "term_id must be >= 1",
        ));
    }
    Ok(raw.into_iter().map(TermId).collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityCreateBody {
    kind: EntityKind,
    name: String,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    terms: Vec<i64>,
    #[serde(default)]
    intrinsics: Vec<i64>,
}

pub async fn create(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<EntityCreateBody>,
) -> ApiResult<(StatusCode, Json<EntityView>)> {
    let req = EntityCreate {
        kind: body.kind,
        name: body.name,
        note: body.note,
        terms: term_ids(body.terms, "terms")?,
        intrinsics: term_ids(body.intrinsics, "intrinsics")?,
    };
    blocking(move || {
        let id = s.app.create_entity(req)?;
        Ok((StatusCode::CREATED, entity_view(&s, id)?))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<EntityView>> {
    let id = entity_id(&raw)?;
    blocking(move || entity_view(&s, id)).await
}

/// 区分「没有这个字段」（None）与「字段为 null」（Some(None)）。
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EntityPatchBody {
    #[serde(default)]
    name: Option<String>,
    #[serde(default, deserialize_with = "double_option")]
    note: Option<Option<String>>,
    #[serde(default)]
    terms: Option<Vec<i64>>,
    #[serde(default)]
    intrinsics: Option<Vec<i64>>,
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<EntityPatchBody>,
) -> ApiResult<Json<EntityView>> {
    let id = entity_id(&raw)?;
    if body.name.is_none()
        && body.note.is_none()
        && body.terms.is_none()
        && body.intrinsics.is_none()
    {
        return Err(ApiError::invalid("patch must contain at least one field"));
    }
    let patch = EntityPatch {
        name: body.name,
        note: body.note,
        terms: body.terms.map(|t| term_ids(t, "terms")).transpose()?,
        intrinsics: body
            .intrinsics
            .map(|t| term_ids(t, "intrinsics"))
            .transpose()?,
    };
    blocking(move || {
        s.app.patch_entity(id, patch)?;
        entity_view(&s, id)
    })
    .await
}

pub async fn delete_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<StatusCode> {
    let id = entity_id(&raw)?;
    blocking(move || {
        s.app.delete_entity(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
