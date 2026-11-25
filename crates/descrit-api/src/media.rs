//! 媒体：缩略图与原图。内容按 asset_id（与 size）寻址，带 ETag 与长期缓存头；原图支持 Range。

use axum::body::Body;
use axum::extract::{RawQuery, Request, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use descrit_app::THUMB_SIZES;
use descrit_domain::{AssetId, MediaType};
use tower::ServiceExt;
use tower_http::services::ServeFile;

use crate::error::{ApiError, ApiResult};
use crate::extract::{PathParam, asset_id, query_pairs};
use crate::{ApiState, blocking};

const IMMUTABLE: &str = "public, max-age=31536000, immutable";

fn etag_matches(headers: &HeaderMap, etag: &str) -> bool {
    headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"))
}

fn not_modified(etag: &str) -> Response {
    let mut res = StatusCode::NOT_MODIFIED.into_response();
    set_cache_headers(res.headers_mut(), etag);
    res
}

fn set_cache_headers(headers: &mut HeaderMap, etag: &str) {
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static(IMMUTABLE));
    if let Ok(v) = HeaderValue::from_str(etag) {
        headers.insert(header::ETAG, v);
    }
}

async fn media_type(s: &ApiState, id: &AssetId) -> ApiResult<MediaType> {
    let (s, id2) = (s.clone(), id.clone());
    blocking(move || Ok(s.queries.asset_media(&id2)?))
        .await?
        .ok_or_else(|| ApiError::not_found(format!("asset {id}")))
}

/// 用 tower-http 发送文件（处理 Range、HEAD），再补上内容类型与缓存头。
async fn serve(
    path: std::path::PathBuf,
    req: Request,
    content_type: &'static str,
    etag: &str,
) -> ApiResult<Response> {
    let res = ServeFile::new(path)
        .oneshot(req)
        .await
        .map_err(|e| ApiError::internal(format!("serve file: {e}")))?;
    if res.status() == StatusCode::NOT_FOUND {
        return Err(ApiError::not_found("media file missing"));
    }
    let mut res = res.map(Body::new);
    res.headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    set_cache_headers(res.headers_mut(), etag);
    Ok(res)
}

pub async fn thumbnail(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
    req: Request,
) -> ApiResult<Response> {
    let id = asset_id(&raw)?;
    let mut size = 256;
    for (k, v) in query_pairs(query.as_deref())? {
        if k == "size" {
            size = v
                .parse::<u32>()
                .ok()
                .filter(|n| THUMB_SIZES.contains(n))
                .ok_or_else(|| ApiError::invalid(format!("size must be one of {THUMB_SIZES:?}")))?;
        }
    }
    media_type(&s, &id).await?;
    let etag = format!("\"{id}-{size}\"");
    if etag_matches(req.headers(), &etag) {
        return Ok(not_modified(&etag));
    }
    let app = s.app.clone();
    let path = blocking(move || match app.thumbnail(&id, size) {
        // 与原图一致：CAS 中没有文件（例如 dev-seed 写入的资源）时为 404
        Err(_) if !app.original_path(&id).exists() => {
            Err(ApiError::not_found("media file missing"))
        }
        r => Ok(r?),
    })
    .await?;
    serve(path, req, "image/jpeg", &etag).await
}

pub async fn original(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    req: Request,
) -> ApiResult<Response> {
    let id = asset_id(&raw)?;
    let media = media_type(&s, &id).await?;
    let etag = format!("\"{id}\"");
    if etag_matches(req.headers(), &etag) {
        return Ok(not_modified(&etag));
    }
    serve(s.app.original_path(&id), req, media.mime(), &etag).await
}
