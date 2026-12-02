//! 错误响应：`{"error": {"code", "message", "details?"}}`。

use axum::Json;
use axum::extract::Request;
use axum::http::{StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use descrit_app::{AppError, ConflictDetails};
use descrit_domain::{DomainError, ErrorCode};
use descrit_query::QueryError;
use serde::Serialize;
use serde_json::{Value, json};

#[derive(Debug)]
pub struct ApiError {
    pub status: StatusCode,
    pub code: ErrorCode,
    pub message: String,
    /// 供界面使用的字段见契约 `ErrorCode` 的说明（如 `revision_conflict` 的 `current_revision`）
    pub details: Option<Value>,
}

#[derive(Serialize)]
struct Body<'a> {
    error: Inner<'a>,
}

#[derive(Serialize)]
struct Inner<'a> {
    code: ErrorCode,
    message: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    details: Option<&'a Value>,
}

impl ApiError {
    pub fn new(status: StatusCode, code: ErrorCode, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
            details: None,
        }
    }

    pub fn with_details(mut self, details: Value) -> Self {
        self.details = Some(details);
        self
    }

    /// 请求中某个字段不合法（`details.path`）。
    pub fn invalid_at(path: impl Into<String>, message: impl Into<String>) -> Self {
        let path = path.into();
        let message = format!("{path}: {}", message.into());
        Self::invalid(message).with_details(json!({ "path": path }))
    }

    pub fn invalid(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, ErrorCode::InvalidRequest, message)
    }

    pub fn not_found(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, ErrorCode::NotFound, message)
    }

    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            ErrorCode::Unauthorized,
            "authentication required",
        )
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, ErrorCode::Forbidden, message)
    }

    pub fn too_large(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::PAYLOAD_TOO_LARGE,
            ErrorCode::PayloadTooLarge,
            message,
        )
    }

    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            ErrorCode::Internal,
            message,
        )
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        if self.status.is_server_error() {
            tracing::error!(code = ?self.code, message = %self.message, "request failed");
        }
        let body = Body {
            error: Inner {
                code: self.code,
                message: &self.message,
                details: self.details.as_ref(),
            },
        };
        (self.status, Json(body)).into_response()
    }
}

impl From<AppError> for ApiError {
    fn from(e: AppError) -> Self {
        let status = match &e {
            AppError::NotFound(_) => StatusCode::NOT_FOUND,
            AppError::Invalid(_) | AppError::InvalidAt { .. } | AppError::InvalidLine { .. } => {
                StatusCode::BAD_REQUEST
            }
            AppError::TooLarge(_) => StatusCode::PAYLOAD_TOO_LARGE,
            AppError::InvalidConfig(_) => StatusCode::BAD_REQUEST,
            AppError::Conflict(_)
            | AppError::ConflictWith { .. }
            | AppError::VocabularyConflict { .. }
            | AppError::EntityConflict { .. }
            | AppError::RevisionConflict { .. }
            | AppError::TermExists { .. }
            | AppError::NearDuplicate { .. }
            | AppError::ModelUnavailable { .. }
            | AppError::RemoteUnavailable { .. } => StatusCode::CONFLICT,
            AppError::PathNotAllowed(_) => StatusCode::FORBIDDEN,
            AppError::Store(_) | AppError::Io(_) | AppError::Internal(_) => {
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let details = match &e {
            AppError::InvalidAt { path, .. } => Some(json!({ "path": path })),
            AppError::InvalidLine { line, .. } => Some(json!({ "line": line })),
            AppError::RevisionConflict { current } => Some(json!({ "current_revision": current })),
            AppError::TermExists { term_id, .. } => Some(json!({ "term_id": term_id })),
            AppError::NearDuplicate { term_ids, .. } => Some(json!({ "term_ids": term_ids })),
            AppError::ModelUnavailable { problem, .. } => Some(json!({ "problem": problem })),
            AppError::RemoteUnavailable {
                provider, problem, ..
            } => Some(json!({ "provider": provider, "problem": problem.as_str() })),
            AppError::VocabularyConflict { vocabulary, .. } => {
                Some(json!({ "reference_vocabulary_id": vocabulary }))
            }
            AppError::EntityConflict { entity, .. } => Some(json!({ "entity_id": entity })),
            AppError::InvalidConfig(c) => Some(json!({ "pointer": c.pointer })),
            AppError::ConflictWith { details, .. } => Some(match details {
                ConflictDetails::Target(t) => json!({ "target_id": t }),
                ConflictDetails::Run(r) => json!({ "run_id": r }),
                ConflictDetails::Export(e) => json!({ "export_id": e }),
                ConflictDetails::CatalogState(state) => json!({ "state": state.as_str() }),
                ConflictDetails::Job(job) => json!({ "job_id": job }),
                ConflictDetails::UsedByKinds(kinds) => json!({ "used_by": kinds }),
                ConflictDetails::UsedByProviders(refs) => json!({ "used_by": refs }),
                ConflictDetails::Problems { target, problems } => match target {
                    Some(t) => json!({ "target_id": t, "problems": problems }),
                    None => json!({ "problems": problems }),
                },
            }),
            _ => None,
        };
        let mut out = Self::new(status, e.code(), e.to_string());
        out.details = details;
        out
    }
}

impl From<QueryError> for ApiError {
    fn from(e: QueryError) -> Self {
        match e {
            QueryError::Invalid(m) => Self::invalid(m),
            QueryError::NotFound(m) => Self::not_found(m),
            QueryError::Conflict(m) => Self::new(StatusCode::CONFLICT, ErrorCode::Conflict, m),
            other => Self::internal(other.to_string()),
        }
    }
}

impl From<DomainError> for ApiError {
    fn from(e: DomainError) -> Self {
        AppError::from(e).into()
    }
}

pub type ApiResult<T> = Result<T, ApiError>;

/// 兜底（契约 README：所有错误响应都是 JSON 的 Error 结构）：把框架或静态文件服务产生的
/// 非 JSON 错误响应（405、416、未经映射的提取器拒绝等）改写为 Error，保留状态码与其它响应头
/// （例如 405 的 `Allow`、416 的 `Content-Range`）。
pub async fn json_errors(req: Request, next: Next) -> Response {
    let res = next.run(req).await;
    let status = res.status();
    let is_json = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.starts_with("application/json"));
    if !(status.is_client_error() || status.is_server_error()) || is_json {
        return res;
    }
    let (parts, body) = res.into_parts();
    let text = axum::body::to_bytes(body, 4096)
        .await
        .ok()
        .and_then(|b| String::from_utf8(b.to_vec()).ok())
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty());
    let message = text.unwrap_or_else(|| status.canonical_reason().unwrap_or("error").to_string());
    let code = match status {
        StatusCode::UNAUTHORIZED => ErrorCode::Unauthorized,
        StatusCode::FORBIDDEN => ErrorCode::Forbidden,
        StatusCode::NOT_FOUND => ErrorCode::NotFound,
        StatusCode::CONFLICT => ErrorCode::Conflict,
        StatusCode::PAYLOAD_TOO_LARGE => ErrorCode::PayloadTooLarge,
        s if s.is_server_error() => ErrorCode::Internal,
        _ => ErrorCode::InvalidRequest,
    };
    let mut out = ApiError::new(status, code, message).into_response();
    for (name, value) in &parts.headers {
        if name != header::CONTENT_TYPE && name != header::CONTENT_LENGTH {
            out.headers_mut().append(name.clone(), value.clone());
        }
    }
    out
}
