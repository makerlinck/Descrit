//! 调用记录：任务项各步的记录、资源各步最近一次的记录、一条完整的记录，以及重新生成的发送图像。

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderValue, header};
use axum::response::{IntoResponse, Response};
use descrit_domain::{CallId, JobId};
use descrit_query::{CallRecordView, CallSummaryList, JobItemCallList};

use crate::error::{ApiError, ApiResult};
use crate::extract::{PathParam, PathParams2, asset_id, ulid};
use crate::{ApiState, blocking};

/// 响应头：重新生成的图像与当时发送的是否相同。
const IMAGE_MATCH: &str = "x-descrit-image-match";

pub async fn job_item(
    State(s): State<ApiState>,
    PathParams2(job, item_key): PathParams2,
) -> ApiResult<Json<JobItemCallList>> {
    let id = ulid(&job, JobId::parse, "job")?;
    blocking(move || {
        s.queries
            .job_item_calls(id, &item_key)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("item {item_key} of job {id}")))
    })
    .await
}

pub async fn asset(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<CallSummaryList>> {
    let id = asset_id(&raw)?;
    blocking(move || {
        s.queries
            .asset_calls(&id)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("asset {id}")))
    })
    .await
}

pub async fn get_one(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<CallRecordView>> {
    let id = ulid(&raw, CallId::parse, "call")?;
    blocking(move || {
        s.queries
            .call(id)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("call {id}")))
    })
    .await
}

pub async fn image(
    State(s): State<ApiState>,
    PathParams2(call, index): PathParams2,
) -> ApiResult<Response> {
    // 下标：非负整数（不接受符号与前导零以外的写法）；否则与超出范围一样 404
    let index: u32 = index
        .parse()
        .ok()
        .filter(|_| !index.is_empty() && index.bytes().all(|b| b.is_ascii_digit()))
        .ok_or_else(|| ApiError::not_found(format!("image {index} of call {call}")))?;
    let image = blocking(move || Ok(s.app.call_image(&call, index)?)).await?;
    let matches = if image.matches { "match" } else { "mismatch" };
    let mut res = image.jpeg.into_response();
    let headers = res.headers_mut();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/jpeg"));
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(IMAGE_MATCH, HeaderValue::from_static(matches));
    Ok(res)
}
