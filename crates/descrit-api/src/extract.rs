//! 提取器：请求体与参数错误统一返回 400 `invalid_request`，非法路径参数返回 404。

use axum::Json;
use axum::extract::{FromRequest, FromRequestParts, Multipart, Path, Request};
use axum::http::request::Parts;
use descrit_domain::{AssetId, IdError};
use serde::de::DeserializeOwned;

use crate::error::{ApiError, ApiResult};

/// `Json<T>`，但拒绝时返回契约中的错误结构。
pub struct ApiJson<T>(pub T);

impl<S, T> FromRequest<S> for ApiJson<T>
where
    T: DeserializeOwned,
    S: Send + Sync,
{
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Json::<T>::from_request(req, state).await {
            Ok(Json(v)) => Ok(Self(v)),
            Err(e) => Err(ApiError::invalid(e.body_text())),
        }
    }
}

/// 单个路径参数（原样的字符串）。无法解码（例如不是合法的 UTF-8）时返回 404 `not_found`，
/// 与格式不合法的 ID 一致。
pub struct PathParam(pub String);

impl<S: Send + Sync> FromRequestParts<S> for PathParam {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, Self::Rejection> {
        match Path::<String>::from_request_parts(parts, state).await {
            Ok(Path(raw)) => Ok(Self(raw)),
            Err(_) => Err(ApiError::not_found("invalid path parameter")),
        }
    }
}

/// `Multipart`，但请求不是 multipart 时返回契约中的错误结构（400 `invalid_request`）。
pub struct ApiMultipart(pub Multipart);

impl<S: Send + Sync> FromRequest<S> for ApiMultipart {
    type Rejection = ApiError;

    async fn from_request(req: Request, state: &S) -> Result<Self, Self::Rejection> {
        match Multipart::from_request(req, state).await {
            Ok(m) => Ok(Self(m)),
            Err(e) => Err(ApiError::invalid(e.body_text())),
        }
    }
}

pub fn asset_id(raw: &str) -> ApiResult<AssetId> {
    AssetId::parse(raw).map_err(|_| ApiError::not_found(format!("asset {raw}")))
}

pub fn ulid<T>(raw: &str, parse: fn(&str) -> Result<T, IdError>, what: &str) -> ApiResult<T> {
    parse(raw).map_err(|_| ApiError::not_found(format!("{what} {raw}")))
}

/// 解析查询字符串（支持重复的键，如 `?status=queued&status=running`）。
pub fn query_pairs(raw: Option<&str>) -> ApiResult<Vec<(String, String)>> {
    let Some(raw) = raw else {
        return Ok(Vec::new());
    };
    raw.split('&')
        .filter(|p| !p.is_empty())
        .map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            Ok((percent_decode(k)?, percent_decode(v)?))
        })
        .collect()
}

fn percent_decode(s: &str) -> ApiResult<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' => {
                let hex = s
                    .get(i + 1..i + 3)
                    .ok_or_else(|| ApiError::invalid("malformed query string"))?;
                out.push(
                    u8::from_str_radix(hex, 16)
                        .map_err(|_| ApiError::invalid("malformed query string"))?,
                );
                i += 2;
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8(out).map_err(|_| ApiError::invalid("query string is not UTF-8"))
}

/// 列表接口的公共参数：可重复的 status、limit、cursor。
pub struct ListParams<S> {
    pub statuses: Vec<S>,
    pub limit: Option<u32>,
    pub cursor: Option<String>,
}

pub fn list_params<S>(
    raw: Option<&str>,
    parse_status: fn(&str) -> Option<S>,
) -> ApiResult<ListParams<S>> {
    let mut params = ListParams {
        statuses: Vec::new(),
        limit: None,
        cursor: None,
    };
    for (k, v) in query_pairs(raw)? {
        match k.as_str() {
            "status" => params.statuses.push(
                parse_status(&v).ok_or_else(|| ApiError::invalid(format!("invalid status {v}")))?,
            ),
            "limit" => {
                params.limit = Some(
                    v.parse()
                        .map_err(|_| ApiError::invalid(format!("invalid limit {v}")))?,
                )
            }
            "cursor" => params.cursor = Some(v),
            _ => {}
        }
    }
    Ok(params)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_repeated_and_encoded_pairs() {
        let pairs = query_pairs(Some("status=queued&status=running&cursor=a%2Bb+c&x")).unwrap();
        assert_eq!(
            pairs,
            vec![
                ("status".into(), "queued".into()),
                ("status".into(), "running".into()),
                ("cursor".into(), "a+b c".into()),
                ("x".into(), "".into()),
            ]
        );
        assert!(query_pairs(Some("a=%zz")).is_err());
        assert!(query_pairs(Some("a=%e4")).is_err());
    }
}
