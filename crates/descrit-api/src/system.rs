//! 系统：健康检查、会话、应用信息。

use axum::Json;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use descrit_domain::MAX_SELECTION_IDS;
use serde::{Deserialize, Serialize};

use crate::ApiState;
use crate::auth::{SESSION_COOKIE, constant_time_eq, session_cookie};
use crate::error::{ApiError, ApiResult};
use crate::extract::ApiJson;

#[derive(Serialize)]
pub struct Health {
    status: &'static str,
    version: String,
}

pub async fn health(State(state): State<ApiState>) -> Json<Health> {
    Json(Health {
        status: "ok",
        version: state.config.version.clone(),
    })
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionCreate {
    token: String,
}

/// 用访问 token 换取会话 cookie（HttpOnly、SameSite=Strict）。
pub async fn create_session(
    State(state): State<ApiState>,
    ApiJson(body): ApiJson<SessionCreate>,
) -> ApiResult<Response> {
    if body.token.is_empty() {
        return Err(ApiError::invalid("token must not be empty"));
    }
    if !constant_time_eq(body.token.as_bytes(), state.config.token.as_bytes()) {
        return Err(ApiError::unauthorized());
    }
    let id = state.sessions.create();
    let cookie = format!("{SESSION_COOKIE}={id}; HttpOnly; SameSite=Strict; Path=/");
    Ok((StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response())
}

/// 注销：幂等，没有会话时同样返回 204 并清除 cookie。
pub async fn delete_session(State(state): State<ApiState>, headers: HeaderMap) -> Response {
    if let Some(id) = session_cookie(&headers) {
        state.sessions.remove(&id);
    }
    let cookie = format!("{SESSION_COOKIE}=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0");
    (StatusCode::NO_CONTENT, [(header::SET_COOKIE, cookie)]).into_response()
}

#[derive(Serialize)]
pub struct Meta {
    version: String,
    mode: &'static str,
    library_path: String,
    limits: Limits,
}

#[derive(Serialize)]
struct Limits {
    max_upload_batch_bytes: u64,
    max_selection_ids: usize,
}

pub async fn meta(State(state): State<ApiState>) -> Json<Meta> {
    Json(Meta {
        version: state.config.version.clone(),
        mode: "server",
        library_path: state.config.library_path.clone(),
        limits: Limits {
            max_upload_batch_bytes: state.config.max_upload_batch_bytes,
            max_selection_ids: MAX_SELECTION_IDS,
        },
    })
}
