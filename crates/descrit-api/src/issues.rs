//! 问题队列：列表、计数、忽略 / 手动解决 / 重新打开。

use axum::Json;
use axum::extract::{RawQuery, State};
use descrit_app::IssueSelection;
use descrit_domain::{IssueId, IssueKind, IssueStatus};
use descrit_query::{IssuePage, IssueStats};
use serde::Deserialize;

use crate::assets::CountResult;
use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, query_pairs};
use crate::terms::{at_most, unique};
use crate::{ApiState, blocking};

/// `IssueSelectionIds.ids` 的上限（契约 `maxItems`）。
const MAX_IDS: usize = 1000;

pub async fn list(
    State(s): State<ApiState>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Json<IssuePage>> {
    let mut kinds = Vec::new();
    let mut statuses = Vec::new();
    let mut limit = None;
    let mut cursor = None;
    for (k, v) in query_pairs(raw.as_deref())? {
        match k.as_str() {
            "kind" => kinds.push(
                IssueKind::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid kind {v}")))?,
            ),
            "status" => statuses.push(
                IssueStatus::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid status {v}")))?,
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
    blocking(move || {
        Ok(Json(s.queries.issues(
            &kinds,
            &statuses,
            limit,
            cursor.as_deref(),
        )?))
    })
    .await
}

pub async fn stats(State(s): State<ApiState>) -> ApiResult<Json<IssueStats>> {
    blocking(move || Ok(Json(s.queries.issue_stats()?))).await
}

/// 契约 `IssueSelection`。
#[derive(Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
enum SelectionBody {
    Ids { ids: Vec<IssueId> },
    Filter { filter: FilterBody },
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FilterBody {
    #[serde(default)]
    kinds: Vec<IssueKind>,
    status: IssueStatus,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ActionBody {
    selection: SelectionBody,
}

impl ActionBody {
    fn selection(self) -> ApiResult<IssueSelection> {
        Ok(match self.selection {
            SelectionBody::Ids { ids } => {
                if ids.is_empty() {
                    return Err(ApiError::invalid_at("selection.ids", "at least one id"));
                }
                at_most(&ids, MAX_IDS, "selection.ids")?;
                unique(&ids, "selection.ids")?;
                IssueSelection::Ids(ids)
            }
            SelectionBody::Filter { filter } => IssueSelection::Filter {
                kinds: filter.kinds,
                status: filter.status,
            },
        })
    }
}

pub async fn dismiss(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<ActionBody>,
) -> ApiResult<Json<CountResult>> {
    let selection = body.selection()?;
    blocking(move || {
        Ok(Json(CountResult {
            count: s.app.dismiss_issues(&selection)?,
        }))
    })
    .await
}

pub async fn resolve(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<ActionBody>,
) -> ApiResult<Json<CountResult>> {
    let selection = body.selection()?;
    blocking(move || {
        Ok(Json(CountResult {
            count: s.app.resolve_issues(&selection)?,
        }))
    })
    .await
}

pub async fn reopen(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<ActionBody>,
) -> ApiResult<Json<CountResult>> {
    let selection = body.selection()?;
    blocking(move || {
        Ok(Json(CountResult {
            count: s.app.reopen_issues(&selection)?,
        }))
    })
    .await
}
