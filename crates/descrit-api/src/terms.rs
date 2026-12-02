//! 词表：自动补全与浏览、新建、批量解析、详情、修改（含弃用与镜像）；等价关系的记录、移除与读取。

use std::collections::HashSet;
use std::hash::Hash;

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::{MemberRef, TermCreate, TermPatch};
use descrit_domain::{
    EquivalenceGroupId, ReferenceTermId, TermCategory, TermId, TermTrait, validate_term_name,
};
use descrit_query::{
    EquivalenceGroupView, TERM_SUGGEST_MAX, TermListQuery, TermPage, TermResolutionItem, TermSort,
    TermUnifyPreviewView, TermView,
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, query_pairs, term_id, ulid};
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

/// 查询参数中的布尔值：`true` / `false`。
fn boolean(key: &str, v: &str) -> ApiResult<bool> {
    match v {
        "true" => Ok(true),
        "false" => Ok(false),
        _ => Err(ApiError::invalid(format!("{key} must be true or false"))),
    }
}

/// q 与 contains 的长度：1..=200 个字符（契约 `maxLength`）。
fn text_param(key: &str, v: String) -> ApiResult<String> {
    let n = v.chars().count();
    if n == 0 || n > MAX_Q_CHARS {
        return Err(ApiError::invalid(format!(
            "{key} must be 1..={MAX_Q_CHARS} characters"
        )));
    }
    Ok(v)
}

pub async fn list(State(s): State<ApiState>, RawQuery(raw): RawQuery) -> ApiResult<Json<TermPage>> {
    let mut q = None;
    let mut contains = None;
    let mut in_use = false;
    let mut include_deprecated = false;
    let mut sort = TermSort::default();
    let mut categories = Vec::new();
    let mut localizable = None;
    let mut limit = None;
    let mut cursor = None;
    for (k, v) in query_pairs(raw.as_deref())? {
        match k.as_str() {
            "q" => q = Some(text_param("q", v)?),
            "contains" => contains = Some(text_param("contains", v)?),
            "in_use" => in_use = boolean("in_use", &v)?,
            "include_deprecated" => include_deprecated = boolean("include_deprecated", &v)?,
            "localizable" => localizable = Some(boolean("localizable", &v)?),
            "sort" => {
                sort = TermSort::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid sort {v}")))?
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
    if q.is_some() && contains.is_some() {
        return Err(ApiError::invalid(
            "contains is only for browsing (not with q)",
        ));
    }
    blocking(move || {
        Ok(Json(s.queries.terms(&TermListQuery {
            q: q.as_deref(),
            in_use,
            contains: contains.as_deref(),
            sort,
            include_deprecated,
            categories: &categories,
            localizable,
            limit,
            cursor: cursor.as_deref(),
        })?))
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
    #[serde(default)]
    deprecated: Option<bool>,
    #[serde(default, deserialize_with = "double_option")]
    replaced_by: Option<Option<i64>>,
    #[serde(default, deserialize_with = "double_option")]
    mirror_of: Option<Option<i64>>,
    #[serde(default, deserialize_with = "double_option")]
    localizable: Option<Option<bool>>,
}

/// 区分「没有这个字段」（None）与「字段为 null」（Some(None)）。
fn double_option<'de, D, T>(d: D) -> Result<Option<Option<T>>, D::Error>
where
    D: Deserializer<'de>,
    T: Deserialize<'de>,
{
    Option::<T>::deserialize(d).map(Some)
}

/// 请求体中可以为 null 的 term_id（契约 `TermId`：≥ 1）。
fn optional_term(v: Option<Option<i64>>, field: &str) -> ApiResult<Option<Option<TermId>>> {
    match v {
        Some(Some(t)) if t < 1 => Err(ApiError::invalid_at(field, "term_id must be >= 1")),
        other => Ok(other.map(|o| o.map(TermId))),
    }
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
        && body.deprecated.is_none()
        && body.replaced_by.is_none()
        && body.mirror_of.is_none()
        && body.localizable.is_none()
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
    let replaced_by = optional_term(body.replaced_by, "replaced_by")?;
    let mirror_of = optional_term(body.mirror_of, "mirror_of")?;
    blocking(move || {
        s.app.patch_term(
            id,
            TermPatch {
                category: body.category,
                traits: body.traits,
                add_aliases: body.add_aliases.unwrap_or_default(),
                remove_aliases: body.remove_aliases.unwrap_or_default(),
                implies,
                deprecated: body.deprecated,
                replaced_by,
                mirror_of,
                localizable: body.localizable,
            },
        )?;
        term_view(&s, id)
    })
    .await
}

// ---------- 等价关系 ----------

/// 契约 `EquivalenceMemberRef`。
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum MemberBody {
    Library { term_id: i64 },
    Reference { reference_term_id: i64 },
}

impl MemberBody {
    fn member(&self, field: &str) -> ApiResult<MemberRef> {
        match *self {
            Self::Library { term_id } if term_id >= 1 => Ok(MemberRef::Library(TermId(term_id))),
            Self::Reference { reference_term_id } if reference_term_id >= 1 => {
                Ok(MemberRef::Reference(ReferenceTermId(reference_term_id)))
            }
            _ => Err(ApiError::invalid_at(field, "id must be >= 1")),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquivalenceBody {
    a: MemberBody,
    b: MemberBody,
}

fn group_view(s: &ApiState, id: EquivalenceGroupId) -> ApiResult<EquivalenceGroupView> {
    s.queries
        .equivalence_group(id)?
        .ok_or_else(|| ApiError::not_found(format!("equivalence group {id}")))
}

/// `POST /api/equivalences`：记录两个词条等价，返回合并后的组。
pub async fn add_equivalence(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<EquivalenceBody>,
) -> ApiResult<Json<EquivalenceGroupView>> {
    let (a, b) = (body.a.member("a")?, body.b.member("b")?);
    blocking(move || {
        let group = s.app.add_equivalence(a, b)?;
        Ok(Json(group_view(&s, group)?))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EquivalenceRemoveBody {
    member: MemberBody,
}

#[derive(Serialize)]
pub struct EquivalenceRemoveResult {
    group: Option<EquivalenceGroupView>,
}

/// `POST /api/equivalences/remove`：把成员移出它所在的组（只剩一个成员时解散）。
pub async fn remove_equivalence(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<EquivalenceRemoveBody>,
) -> ApiResult<Json<EquivalenceRemoveResult>> {
    let member = body.member.member("member")?;
    blocking(move || {
        let group = match s.app.remove_equivalence(member)? {
            Some(g) => Some(group_view(&s, g)?),
            None => None,
        };
        Ok(Json(EquivalenceRemoveResult { group }))
    })
    .await
}

/// `GET /api/equivalences/{group_id}`。
pub async fn get_equivalence(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<EquivalenceGroupView>> {
    let id = ulid(&raw, EquivalenceGroupId::parse, "equivalence group")?;
    blocking(move || Ok(Json(group_view(&s, id)?))).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct UnifyBody {
    representative: i64,
    #[serde(default)]
    deprecate_others: bool,
}

impl UnifyBody {
    fn representative(&self) -> ApiResult<TermId> {
        if self.representative < 1 {
            return Err(ApiError::invalid_at("representative", "must be >= 1"));
        }
        Ok(TermId(self.representative))
    }
}

/// `POST /api/equivalences/{group_id}/unify/preview`：只读；deprecate_others 只用于提交，这里忽略。
pub async fn preview_unify(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<UnifyBody>,
) -> ApiResult<Json<TermUnifyPreviewView>> {
    let id = ulid(&raw, EquivalenceGroupId::parse, "equivalence group")?;
    let representative = body.representative()?;
    blocking(move || Ok(Json(s.queries.unify_preview(id, representative)?))).await
}

/// `POST /api/equivalences/{group_id}/unify`：创建 term_unify 任务（202）。
pub async fn unify(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<UnifyBody>,
) -> ApiResult<(StatusCode, Json<descrit_query::JobView>)> {
    let id = ulid(&raw, EquivalenceGroupId::parse, "equivalence group")?;
    let representative = body.representative()?;
    blocking(move || {
        let job = s
            .app
            .unify_terms(id, representative, body.deprecate_others)?;
        Ok((StatusCode::ACCEPTED, crate::jobs::view(&s, job)?))
    })
    .await
}
