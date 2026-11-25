//! 任务：列表、详情、逐项状态、取消、重试、清除。

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_domain::{ItemStatus, JobId, JobStatus};
use descrit_query::{JobItemPage, JobPage, JobView};

use crate::assets::CountResult;
use crate::error::{ApiError, ApiResult};
use crate::extract::{PathParam, list_params, query_pairs, ulid};
use crate::{ApiState, blocking};

fn job_id(raw: &str) -> ApiResult<JobId> {
    ulid(raw, JobId::parse, "job")
}

pub(crate) fn view(s: &ApiState, id: JobId) -> ApiResult<Json<JobView>> {
    s.queries
        .job(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("job {id}")))
}

pub async fn list(State(s): State<ApiState>, RawQuery(raw): RawQuery) -> ApiResult<Json<JobPage>> {
    let p = list_params(raw.as_deref(), JobStatus::parse)?;
    let mut with_failed_items = false;
    for (k, v) in query_pairs(raw.as_deref())? {
        if k == "with_failed_items" {
            with_failed_items = match v.as_str() {
                "true" => true,
                "false" => false,
                _ => {
                    return Err(ApiError::invalid(format!(
                        "with_failed_items must be true or false, got {v}"
                    )));
                }
            };
        }
    }
    blocking(move || {
        Ok(Json(s.queries.jobs(
            &p.statuses,
            with_failed_items,
            p.limit,
            p.cursor.as_deref(),
        )?))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<JobView>> {
    let id = job_id(&raw)?;
    blocking(move || view(&s, id)).await
}

pub async fn items(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<JobItemPage>> {
    let id = job_id(&raw)?;
    let p = list_params(query.as_deref(), ItemStatus::parse)?;
    blocking(move || {
        s.queries
            .job_items(id, &p.statuses, p.limit, p.cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("job {id}")))
    })
    .await
}

pub async fn cancel(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<JobView>> {
    let id = job_id(&raw)?;
    blocking(move || {
        s.app.cancel_job(id)?;
        view(&s, id)
    })
    .await
}

pub async fn retry(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<JobView>> {
    let id = job_id(&raw)?;
    blocking(move || {
        s.app.retry_job(id)?;
        view(&s, id)
    })
    .await
}

pub async fn remove(State(s): State<ApiState>, PathParam(raw): PathParam) -> ApiResult<StatusCode> {
    let id = job_id(&raw)?;
    blocking(move || {
        s.app.delete_job(id)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub async fn clear_finished(State(s): State<ApiState>) -> ApiResult<Json<CountResult>> {
    blocking(move || {
        Ok(Json(CountResult {
            count: s.app.clear_finished_jobs()?,
        }))
    })
    .await
}
