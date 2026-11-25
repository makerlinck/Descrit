//! 词表：自动补全与浏览、新建、批量解析、详情、修改。

use std::collections::HashSet;
use std::hash::Hash;

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::{TermCreate, TermPatch};
use descrit_domain::{TermCategory, TermId, TermTrait, validate_term_name};
use descrit_query::{TERM_SUGGEST_MAX, TermPage, TermResolutionItem, TermView};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, query_pairs, term_id};
use crate::{ApiState, blocking};

/// 列表上限（契约 `maxItems`）。
const MAX_ALIASES: usize = 50;
const MAX_IMPLIES: usize = 50;
const MAX_RESOLVE: usize = 200;
/// q 的长度上限（契约 `maxLength`）。
const MAX_Q_CHARS: usize = 200;

pub(crate) fn unique<T: Eq + Hash>(items: &[T], field: &str) -> ApiResult<()> {
    let mut seen = HashSet::with_capacity(items.len());
    if let Some(i) = items.iter().position(|x| !seen.insert(x)) {
        return Err(ApiError::invalid_at(
            format!("{field}[{i}]"),
            "duplicate item",
        ));
    }
    Ok(())
}

pub(crate) fn at_most<T>(items: &[T], max: usize, field: &str) -> ApiResult<()> {
    if items.len() > max {
        return Err(ApiError::invalid_at(
            field.to_string(),
            format!("at most {max} items"),
        ));
    }
    Ok(())
}

fn term_view(s: &ApiState, id: TermId) -> ApiResult<Json<TermView>> {
    s.queries
        .term(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("term {id}")))
}

pub async fn list(State(s): State<ApiState>, RawQuery(raw): RawQuery) -> ApiResult<Json<TermPage>> {
    let mut q = None;
    let mut categories = Vec::new();
    let mut limit = None;
    let mut cursor = None;
    for (k, v) in query_pairs(raw.as_deref())? {
        match k.as_str() {
            "q" => {
                let n = v.chars().count();
                if n == 0 || n > MAX_Q_CHARS {
                    return Err(ApiError::invalid(format!(
                        "q must be 1..={MAX_Q_CHARS} characters"
                    )));
                }
                q = Some(v);
            }
            "category" => categories.push(
                TermCategory::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid category {v}")))?,
            ),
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
    if q.is_some() && limit.is_some_and(|l| l > TERM_SUGGEST_MAX) {
        return Err(ApiError::invalid(format!(
            "limit must be at most {TERM_SUGGEST_MAX} when q is given"
        )));
    }
    blocking(move || {
        Ok(Json(s.queries.terms(
            q.as_deref(),
            &categories,
            limit,
            cursor.as_deref(),
        )?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermCreateBody {
    name: String,
    category: TermCategory,
    #[serde(default)]
    traits: Vec<TermTrait>,
    #[serde(default)]
    aliases: Vec<String>,
    #[serde(default)]
    allow_near_duplicate: bool,
}

pub async fn create(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<TermCreateBody>,
) -> ApiResult<(StatusCode, Json<TermView>)> {
    unique(&body.traits, "traits")?;
    at_most(&body.aliases, MAX_ALIASES, "aliases")?;
    unique(&body.aliases, "aliases")?;
    blocking(move || {
        let id = s.app.create_term(TermCreate {
            name: body.name,
            category: body.category,
            traits: body.traits,
            aliases: body.aliases,
            allow_near_duplicate: body.allow_near_duplicate,
        })?;
        Ok((StatusCode::CREATED, term_view(&s, id)?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermResolveBody {
    names: Vec<String>,
}

#[derive(Serialize)]
pub struct TermResolution {
    items: Vec<TermResolutionItem>,
}

pub async fn resolve(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<TermResolveBody>,
) -> ApiResult<Json<TermResolution>> {
    if body.names.is_empty() {
        return Err(ApiError::invalid_at("names", "at least one name"));
    }
    at_most(&body.names, MAX_RESOLVE, "names")?;
    let names = body
        .names
        .iter()
        .enumerate()
        .map(|(i, n)| {
            validate_term_name(n)
                .map_err(|e| ApiError::invalid_at(format!("names[{i}]"), e.to_string()))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    blocking(move || {
        Ok(Json(TermResolution {
            items: s.queries.resolve_terms(&names)?,
        }))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<TermView>> {
    let id = term_id(&raw)?;
    blocking(move || term_view(&s, id)).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TermPatchBody {
    #[serde(default)]
    category: Option<TermCategory>,
    #[serde(default)]
    traits: Option<Vec<TermTrait>>,
    #[serde(default)]
    add_aliases: Option<Vec<String>>,
    #[serde(default)]
    remove_aliases: Option<Vec<String>>,
    #[serde(default)]
    implies: Option<Vec<i64>>,
}

pub async fn patch_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<TermPatchBody>,
) -> ApiResult<Json<TermView>> {
    let id = term_id(&raw)?;
    if body.category.is_none()
        && body.traits.is_none()
        && body.add_aliases.is_none()
        && body.remove_aliases.is_none()
        && body.implies.is_none()
    {
        return Err(ApiError::invalid("patch must contain at least one field"));
    }
    if let Some(traits) = &body.traits {
        unique(traits, "traits")?;
    }
    for (field, list) in [
        ("add_aliases", &body.add_aliases),
        ("remove_aliases", &body.remove_aliases),
    ] {
        if let Some(list) = list {
            at_most(list, MAX_ALIASES, field)?;
            unique(list, field)?;
        }
    }
    let implies = match &body.implies {
        Some(list) => {
            at_most(list, MAX_IMPLIES, "implies")?;
            unique(list, "implies")?;
            if let Some(i) = list.iter().position(|t| *t < 1) {
                return Err(ApiError::invalid_at(
                    format!("implies[{i}]"),
                    "term_id must be >= 1",
                ));
            }
            Some(list.iter().map(|t| TermId(*t)).collect())
        }
        None => None,
    };
    blocking(move || {
        s.app.patch_term(
            id,
            TermPatch {
                category: body.category,
                traits: body.traits,
                add_aliases: body.add_aliases.unwrap_or_default(),
                remove_aliases: body.remove_aliases.unwrap_or_default(),
                implies,
            },
        )?;
        term_view(&s, id)
    })
    .await
}
