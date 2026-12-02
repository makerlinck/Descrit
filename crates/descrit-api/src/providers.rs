//! 远程提供方与凭据：LLM 提供方（多个模型）、区域提供方、列出端点上的模型、测试，以及凭据（只写）。

use axum::Json;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use descrit_app::{
    CredentialInfo, LlmEndpointInput, LlmModelInput, LlmProviderInfo, LlmProviderInput,
    RegionProviderInfo, RegionProviderInput, RemoteFailure,
};
use descrit_domain::{
    JsonMode, LlmProtocol, ProposalKind, ProviderRef, RegionInfo, RemoteProviderProblem, Timestamp,
    llm_provider_id, region_provider_id,
};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam};
use crate::{ApiState, blocking};

// ---------- 请求体 ----------

const fn default_llm_timeout() -> i64 {
    120
}
const fn default_llm_concurrency() -> i64 {
    2
}
const fn default_json_mode() -> JsonMode {
    JsonMode::JsonSchema
}
const fn default_max_output_tokens() -> i64 {
    4096
}
const fn default_llm_image_edge() -> i64 {
    1568
}
const fn default_region_concurrency() -> i64 {
    2
}
const fn default_region_timeout() -> i64 {
    60
}
const fn default_region_image_edge() -> i64 {
    1280
}

/// 整数字段：负数或过大时 400（details.path）；具体范围由用例检查。
fn uint(v: i64, path: &str) -> ApiResult<u32> {
    u32::try_from(v).map_err(|_| ApiError::invalid_at(path, "out of range"))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EndpointBody {
    protocol: LlmProtocol,
    base_url: String,
    #[serde(default)]
    credential: Option<String>,
    #[serde(default = "default_llm_timeout")]
    timeout_seconds: i64,
}

impl EndpointBody {
    fn input(self, prefix: &str) -> ApiResult<LlmEndpointInput> {
        Ok(LlmEndpointInput {
            protocol: self.protocol,
            base_url: self.base_url,
            credential: self.credential,
            timeout_seconds: uint(self.timeout_seconds, &format!("{prefix}timeout_seconds"))?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ModelBody {
    #[serde(default)]
    key: Option<String>,
    model: String,
    #[serde(default = "default_json_mode")]
    json_mode: JsonMode,
    #[serde(default = "default_max_output_tokens")]
    max_output_tokens: i64,
    #[serde(default = "default_llm_image_edge")]
    max_image_edge: i64,
    #[serde(default)]
    revision: Option<String>,
}

impl ModelBody {
    fn input(self, at: &str) -> ApiResult<LlmModelInput> {
        Ok(LlmModelInput {
            key: self.key,
            model: self.model,
            json_mode: self.json_mode,
            max_output_tokens: uint(self.max_output_tokens, &format!("{at}.max_output_tokens"))?,
            max_image_edge: uint(self.max_image_edge, &format!("{at}.max_image_edge"))?,
            revision: self.revision,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmProviderBody {
    protocol: LlmProtocol,
    base_url: String,
    #[serde(default)]
    credential: Option<String>,
    #[serde(default = "default_llm_concurrency")]
    concurrency: i64,
    #[serde(default = "default_llm_timeout")]
    timeout_seconds: i64,
    #[serde(default)]
    models: Vec<ModelBody>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LlmTestBody {
    endpoint: EndpointBody,
    model: ModelBody,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RegionProviderBody {
    base_url: String,
    #[serde(default)]
    credential: Option<String>,
    #[serde(default = "default_region_concurrency")]
    concurrency: i64,
    #[serde(default = "default_region_timeout")]
    timeout_seconds: i64,
    #[serde(default = "default_region_image_edge")]
    max_image_edge: i64,
}

impl RegionProviderBody {
    fn input(self) -> ApiResult<RegionProviderInput> {
        Ok(RegionProviderInput {
            base_url: self.base_url,
            credential: self.credential,
            concurrency: uint(self.concurrency, "concurrency")?,
            timeout_seconds: uint(self.timeout_seconds, "timeout_seconds")?,
            max_image_edge: uint(self.max_image_edge, "max_image_edge")?,
        })
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CredentialPutBody {
    secret: String,
}

// ---------- 响应 ----------

#[derive(Serialize)]
pub struct LlmModelView {
    key: String,
    model: String,
    provider: String,
    json_mode: JsonMode,
    max_output_tokens: u32,
    max_image_edge: u32,
    revision: Option<String>,
    used_by: Vec<ProposalKind>,
}

#[derive(Serialize)]
pub struct LlmProviderView {
    name: String,
    protocol: LlmProtocol,
    base_url: String,
    credential: Option<String>,
    concurrency: u32,
    timeout_seconds: u32,
    models: Vec<LlmModelView>,
    problem: Option<RemoteProviderProblem>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

fn llm_view(info: LlmProviderInfo) -> LlmProviderView {
    let r = info.record;
    let models = r
        .models
        .into_iter()
        .zip(info.used_by)
        .map(|(m, used_by)| LlmModelView {
            provider: llm_provider_id(&r.name, &m.key),
            key: m.key,
            model: m.model,
            json_mode: m.json_mode,
            max_output_tokens: m.max_output_tokens,
            max_image_edge: m.max_image_edge,
            revision: m.revision,
            used_by,
        })
        .collect();
    LlmProviderView {
        name: r.name,
        protocol: r.protocol,
        base_url: r.base_url,
        credential: r.credential,
        concurrency: r.concurrency,
        timeout_seconds: r.timeout_seconds,
        models,
        problem: info.problem,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

#[derive(Serialize)]
pub struct List<T> {
    items: Vec<T>,
}

#[derive(Serialize)]
pub struct RegionProviderView {
    name: String,
    provider: String,
    base_url: String,
    credential: Option<String>,
    concurrency: u32,
    timeout_seconds: u32,
    max_image_edge: u32,
    problem: Option<RemoteProviderProblem>,
    used_by: Vec<ProposalKind>,
    created_at: Timestamp,
    updated_at: Timestamp,
}

fn region_view(info: RegionProviderInfo) -> RegionProviderView {
    let r = info.record;
    RegionProviderView {
        provider: region_provider_id(&r.name),
        name: r.name,
        base_url: r.base_url,
        credential: r.credential,
        concurrency: r.concurrency,
        timeout_seconds: r.timeout_seconds,
        max_image_edge: r.max_image_edge,
        problem: info.problem,
        used_by: info.used_by,
        created_at: r.created_at,
        updated_at: r.updated_at,
    }
}

#[derive(Serialize)]
pub struct ListingItem {
    id: String,
    owned_by: Option<String>,
}

#[derive(Serialize)]
pub struct ModelListingView {
    ok: bool,
    models: Option<Vec<ListingItem>>,
    error: Option<RemoteFailure>,
}

#[derive(Serialize)]
pub struct LlmTestView {
    ok: bool,
    latency_ms: f64,
    vision: Option<bool>,
    json: Option<bool>,
    error: Option<RemoteFailure>,
}

/// 契约 `RegionInfo`（不含 `/info` 的 max_image_edge：它只影响发送的图像）。
#[derive(Serialize)]
pub struct RegionInfoView {
    protocol: String,
    model: String,
    revision: Option<String>,
    adapter: Option<String>,
    max_queries: u32,
}

impl From<RegionInfo> for RegionInfoView {
    fn from(i: RegionInfo) -> Self {
        Self {
            protocol: i.protocol,
            model: i.model,
            revision: i.revision,
            adapter: i.adapter,
            max_queries: i.max_queries,
        }
    }
}

#[derive(Serialize)]
pub struct RegionTestView {
    ok: bool,
    latency_ms: f64,
    info: Option<RegionInfoView>,
    error: Option<RemoteFailure>,
}

#[derive(Serialize)]
pub struct CredentialView {
    name: String,
    used_by: Vec<ProviderRef>,
    updated_at: Timestamp,
}

impl From<CredentialInfo> for CredentialView {
    fn from(c: CredentialInfo) -> Self {
        Self {
            name: c.name,
            used_by: c.used_by,
            updated_at: c.updated_at,
        }
    }
}

fn created_status(created: bool) -> StatusCode {
    if created {
        StatusCode::CREATED
    } else {
        StatusCode::OK
    }
}

// ---------- LLM 提供方 ----------

pub async fn list_llm(State(s): State<ApiState>) -> ApiResult<Json<List<LlmProviderView>>> {
    blocking(move || {
        Ok(Json(List {
            items: s.app.llm_providers()?.into_iter().map(llm_view).collect(),
        }))
    })
    .await
}

pub async fn put_llm(
    State(s): State<ApiState>,
    PathParam(name): PathParam,
    ApiJson(body): ApiJson<LlmProviderBody>,
) -> ApiResult<(StatusCode, Json<LlmProviderView>)> {
    let mut models = Vec::with_capacity(body.models.len());
    for (i, m) in body.models.into_iter().enumerate() {
        models.push(m.input(&format!("models[{i}]"))?);
    }
    let input = LlmProviderInput {
        protocol: body.protocol,
        base_url: body.base_url,
        credential: body.credential,
        concurrency: uint(body.concurrency, "concurrency")?,
        timeout_seconds: uint(body.timeout_seconds, "timeout_seconds")?,
        models,
    };
    blocking(move || {
        let (info, created) = s.app.put_llm_provider(&name, input)?;
        Ok((created_status(created), Json(llm_view(info))))
    })
    .await
}

pub async fn delete_llm(
    State(s): State<ApiState>,
    PathParam(name): PathParam,
) -> ApiResult<StatusCode> {
    blocking(move || {
        s.app.delete_llm_provider(&name)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub async fn list_models(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<EndpointBody>,
) -> ApiResult<Json<ModelListingView>> {
    let input = body.input("")?;
    blocking(move || {
        Ok(Json(match s.app.list_llm_models(&input)? {
            Ok(models) => ModelListingView {
                ok: true,
                models: Some(
                    models
                        .into_iter()
                        .map(|m| ListingItem {
                            id: m.id,
                            owned_by: m.owned_by,
                        })
                        .collect(),
                ),
                error: None,
            },
            Err(error) => ModelListingView {
                ok: false,
                models: None,
                error: Some(error),
            },
        }))
    })
    .await
}

pub async fn test_llm(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<LlmTestBody>,
) -> ApiResult<Json<LlmTestView>> {
    let endpoint = body.endpoint.input("endpoint.")?;
    let model = body.model.input("model")?;
    blocking(move || {
        let r = s.app.test_llm_model(&endpoint, &model)?;
        Ok(Json(LlmTestView {
            ok: r.error.is_none(),
            latency_ms: r.latency_ms,
            vision: r.vision,
            json: r.json,
            error: r.error,
        }))
    })
    .await
}

/// `PUT /api/llm/providers/models`、`…/test`：名称是保留的（400）。
pub async fn put_reserved() -> ApiError {
    ApiError::invalid_at("name", "models and test are reserved provider names")
}

/// `DELETE /api/llm/providers/models`、`…/test`：不存在这样的提供方（404）。
pub async fn delete_reserved() -> ApiError {
    ApiError::not_found("provider does not exist")
}

// ---------- 区域提供方 ----------

pub async fn list_region(State(s): State<ApiState>) -> ApiResult<Json<List<RegionProviderView>>> {
    blocking(move || {
        Ok(Json(List {
            items: s
                .app
                .region_providers()?
                .into_iter()
                .map(region_view)
                .collect(),
        }))
    })
    .await
}

pub async fn put_region(
    State(s): State<ApiState>,
    PathParam(name): PathParam,
    ApiJson(body): ApiJson<RegionProviderBody>,
) -> ApiResult<(StatusCode, Json<RegionProviderView>)> {
    let input = body.input()?;
    blocking(move || {
        let (info, created) = s.app.put_region_provider(&name, input)?;
        Ok((created_status(created), Json(region_view(info))))
    })
    .await
}

pub async fn delete_region(
    State(s): State<ApiState>,
    PathParam(name): PathParam,
) -> ApiResult<StatusCode> {
    blocking(move || {
        s.app.delete_region_provider(&name)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

pub async fn test_region(
    State(s): State<ApiState>,
    ApiJson(body): ApiJson<RegionProviderBody>,
) -> ApiResult<Json<RegionTestView>> {
    let input = body.input()?;
    blocking(move || {
        let r = s.app.test_region_provider(&input)?;
        Ok(Json(RegionTestView {
            ok: r.error.is_none(),
            latency_ms: r.latency_ms,
            info: r.info.map(Into::into),
            error: r.error,
        }))
    })
    .await
}

// ---------- 凭据 ----------

pub async fn list_credentials(State(s): State<ApiState>) -> ApiResult<Json<List<CredentialView>>> {
    blocking(move || {
        Ok(Json(List {
            items: s.app.credentials()?.into_iter().map(Into::into).collect(),
        }))
    })
    .await
}

/// 请求体自己解析：解析失败的信息只给出类别，不回显请求体中的任何值（其中有明文）。
pub async fn put_credential(
    State(s): State<ApiState>,
    PathParam(name): PathParam,
    body: Bytes,
) -> ApiResult<(StatusCode, Json<CredentialView>)> {
    let body: CredentialPutBody = serde_json::from_slice(&body).map_err(|e| {
        ApiError::invalid(match e.classify() {
            serde_json::error::Category::Syntax | serde_json::error::Category::Eof => {
                "the request body is not valid JSON"
            }
            _ => "the request body must be an object with exactly one string field secret",
        })
    })?;
    blocking(move || {
        let (info, created) = s.app.put_credential(&name, &body.secret)?;
        Ok((created_status(created), Json(info.into())))
    })
    .await
}

pub async fn delete_credential(
    State(s): State<ApiState>,
    PathParam(name): PathParam,
) -> ApiResult<StatusCode> {
    blocking(move || {
        s.app.delete_credential(&name)?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
