//! 抽检批次（契约 `/api/review-batches*`）：列表、发起、预览、详情、成员、决定、取消、撤销。

use axum::Json;
use axum::extract::{RawQuery, State};
use axum::http::StatusCode;
use descrit_app::BatchCreate;
use descrit_domain::{BatchId, BatchStatus, BatchVerdict, check_rate};
use descrit_query::{ReviewBatchMemberPage, ReviewBatchPage, ReviewBatchPreview, ReviewBatchView};
use serde::Deserialize;

use crate::assets::Selection;
use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, query_pairs, ulid};
use crate::{ApiState, blocking};

fn batch_id(raw: &str) -> ApiResult<BatchId> {
    ulid(raw, BatchId::parse, "review batch")
}

fn view(s: &ApiState, id: BatchId) -> ApiResult<Json<ReviewBatchView>> {
    s.queries
        .review_batch(id)?
        .map(Json)
        .ok_or_else(|| ApiError::not_found(format!("review batch {id}")))
}

fn limit(v: &str) -> ApiResult<u32> {
    v.parse::<u32>()
        .map_err(|_| ApiError::invalid(format!("invalid limit {v}")))
}

pub async fn list(
    State(s): State<ApiState>,
    RawQuery(raw): RawQuery,
) -> ApiResult<Json<ReviewBatchPage>> {
    let mut statuses = Vec::new();
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(raw.as_deref())? {
        match k.as_str() {
            "status" => statuses.push(
                BatchStatus::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid status {v}")))?,
            ),
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || {
        Ok(Json(s.queries.review_batches(
            &statuses,
            lim,
            cursor.as_deref(),
        )?))
    })
    .await
}

/// 契约 `ReviewBatchCreate`。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreateBody {
    title: String,
    selection: Selection,
    sample_rate: f64,
    pass_threshold: f64,
    #[serde(default)]
    defect_threshold: Option<f64>,
    #[serde(default)]
    sample_seed: Option<String>,
}

pub async fn create(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<CreateBody>,
) -> ApiResult<(StatusCode, Json<ReviewBatchView>)> {
    blocking(move || {
        let req = BatchCreate {
            title: body.title,
            sample_rate: body.sample_rate,
            pass_threshold: body.pass_threshold,
            defect_threshold: body.defect_threshold,
            sample_seed: body.sample_seed,
        };
        // 先校验参数（不必为不合法的请求展开选择）
        descrit_domain::BatchParams::new(
            &req.title,
            req.sample_rate,
            req.pass_threshold,
            req.defect_threshold,
            req.sample_seed.clone().unwrap_or_else(|| "-".into()),
        )
        .map_err(descrit_app::AppError::from)?;
        let assets = body.selection.resolve(&s)?;
        let id = s.app.create_review_batch(req, &assets)?;
        Ok((StatusCode::CREATED, view(&s, id)?))
    })
    .await
}

/// 契约 `ReviewBatchPreviewRequest`。
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PreviewBody {
    selection: Selection,
    sample_rate: f64,
}

pub async fn preview(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<PreviewBody>,
) -> ApiResult<Json<ReviewBatchPreview>> {
    check_rate(body.sample_rate, "sample_rate").map_err(descrit_app::AppError::from)?;
    blocking(move || {
        let assets = body.selection.resolve(&s)?;
        Ok(Json(
            s.queries.preview_review_batch(&assets, body.sample_rate)?,
        ))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<ReviewBatchView>> {
    let id = batch_id(&raw)?;
    blocking(move || view(&s, id)).await
}

pub async fn members(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ReviewBatchMemberPage>> {
    let id = batch_id(&raw)?;
    let mut sampled = None;
    let mut verdicts = Vec::new();
    let mut lim = None;
    let mut cursor = None;
    for (k, v) in query_pairs(query.as_deref())? {
        match k.as_str() {
            "sampled" => {
                sampled = Some(match v.as_str() {
                    "true" => true,
                    "false" => false,
                    _ => return Err(ApiError::invalid(format!("invalid sampled {v}"))),
                })
            }
            "verdict" => {
                let verdict = BatchVerdict::parse(&v)
                    .ok_or_else(|| ApiError::invalid(format!("invalid verdict {v}")))?;
                if !verdicts.contains(&verdict) {
                    verdicts.push(verdict);
                }
            }
            "limit" => lim = Some(limit(&v)?),
            "cursor" => cursor = Some(v),
            _ => {}
        }
    }
    blocking(move || {
        s.queries
            .review_batch_members(id, sampled, &verdicts, lim, cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("review batch {id}")))
    })
    .await
}

pub async fn decide(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<ReviewBatchView>> {
    let id = batch_id(&raw)?;
    blocking(move || {
        s.app.decide_review_batch(id)?;
        view(&s, id)
    })
    .await
}

pub async fn cancel(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<ReviewBatchView>> {
    let id = batch_id(&raw)?;
    blocking(move || {
        s.app.cancel_review_batch(id)?;
        view(&s, id)
    })
    .await
}

pub async fn revoke(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<ReviewBatchView>> {
    let id = batch_id(&raw)?;
    blocking(move || {
        s.app.revoke_review_batch(id)?;
        view(&s, id)
    })
    .await
}
