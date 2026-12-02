//! 远程提供方（LLM 与区域）与凭据：配置的保存与删除、列出端点上的模型、测试，以及由配置构造请求的端点。
//!
//! - 凭据的明文只经 [`Secrets`] 端口存取（数据目录中的加密文件），数据库中的提供方只按名称引用；明文不进日志、
//!   错误信息与 Debug 输出（[`Secret`] 的 Debug / Display 为 `***`）；
//! - 凭据与提供方的写入互斥：保存提供方时检查凭据存在、删除凭据时检查没有提供方引用，两者不会交错；
//! - 测试与列出模型不做传输重试（端点的 `retry` 为 false）、不排队（`limiter` 为 None）。

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::{Duration, Instant};

use descrit_domain::{
    JsonMode, LlmProtocol, ProposalKind, ProviderRef, ProviderType, RegionInfo, RegionQuery,
    RegionQueryKind, RegionStatus, RemoteProviderProblem, Timestamp, derive_model_key,
    llm_provider_id, normalize_secret, region_provider_id, valid_credential_name,
    valid_provider_name, valid_slug,
};
use serde::Serialize;
use serde_json::json;

use crate::{
    App, AppError, AppResult, CallLog, ChatMessage, ChatRequest, ConflictDetails, Event, Finish,
    Limiter, LlmEndpoint, ModelListing, OutputSchema, Part, RegionEndpoint, RemoteError, RgbaImage,
    Role, Secret, Tx, UnavailableKind, read_autofill,
};

// ---------- 记录 ----------

/// LLM 提供方下一个已启用的模型（契约 `LlmModel` 的存储形式）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmModelRecord {
    /// 提供方内唯一，创建后不变
    pub key: String,
    /// 上游的模型 id（原样）
    pub model: String,
    pub json_mode: JsonMode,
    pub max_output_tokens: u32,
    pub max_image_edge: u32,
    pub revision: Option<String>,
}

impl LlmModelRecord {
    /// 提议的 `provider_version`：`<上游模型 id>@<revision>`，没有 revision 时为 `@-`。
    pub fn provider_version(&self) -> String {
        format!("{}@{}", self.model, self.revision.as_deref().unwrap_or("-"))
    }
}

/// LLM 提供方（一个端点，可以启用多个模型）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmProviderRecord {
    pub name: String,
    pub protocol: LlmProtocol,
    /// 规范化之后的 base_url
    pub base_url: String,
    /// 引用的凭据名称
    pub credential: Option<String>,
    pub concurrency: u32,
    pub timeout_seconds: u32,
    /// 按 key 升序
    pub models: Vec<LlmModelRecord>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

impl LlmProviderRecord {
    pub fn model(&self, key: &str) -> Option<&LlmModelRecord> {
        self.models.iter().find(|m| m.key == key)
    }
}

/// 区域提供方（一个端点一个模型，模型由 `/info` 报告）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionProviderRecord {
    pub name: String,
    pub base_url: String,
    pub credential: Option<String>,
    pub concurrency: u32,
    pub timeout_seconds: u32,
    pub max_image_edge: u32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

// ---------- 端口 ----------

/// 一个凭据的元数据。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialMeta {
    pub name: String,
    pub updated_at: Timestamp,
}

/// 凭据存储的失败（读写加密文件）。信息中不含明文。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("credential store: {0}")]
pub struct SecretsError(pub String);

impl From<SecretsError> for AppError {
    fn from(e: SecretsError) -> Self {
        AppError::Internal(e.to_string())
    }
}

/// 凭据的存储（明文只经这里存取）。
pub trait Secrets: Send + Sync {
    /// 全部凭据，按名称升序。
    fn list(&self) -> Result<Vec<CredentialMeta>, SecretsError>;
    fn get(&self, name: &str) -> Result<Option<Secret>, SecretsError>;
    /// 新建或替换；返回是否为新建。
    fn put(&self, name: &str, secret: &Secret, now: Timestamp) -> Result<bool, SecretsError>;
    /// 不存在时返回 false。
    fn delete(&self, name: &str) -> Result<bool, SecretsError>;
}

/// 提供方 base_url 的校验与规范化（与出站请求的防护规则一致）：http 或 https，有主机，不带用户信息、查询串与片段，
/// 字面 IP 不能是链路本地、组播、未指定或保留地址；去掉首尾空白与末尾的 `/`。错误信息中的地址已脱敏。
pub trait EndpointPolicy: Send + Sync {
    fn base_url(&self, raw: &str) -> Result<String, String>;
}

// ---------- 输入 ----------

/// 连接一个 LLM 端点所需的参数（契约 `LlmEndpointInput`，默认值已补全）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmEndpointInput {
    pub protocol: LlmProtocol,
    pub base_url: String,
    pub credential: Option<String>,
    pub timeout_seconds: u32,
}

/// 契约 `LlmModelInput`（默认值已补全）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmModelInput {
    pub key: Option<String>,
    pub model: String,
    pub json_mode: JsonMode,
    pub max_output_tokens: u32,
    pub max_image_edge: u32,
    pub revision: Option<String>,
}

/// 契约 `LlmProviderInput`（默认值已补全）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmProviderInput {
    pub protocol: LlmProtocol,
    pub base_url: String,
    pub credential: Option<String>,
    pub concurrency: u32,
    pub timeout_seconds: u32,
    pub models: Vec<LlmModelInput>,
}

/// 契约 `RegionProviderInput`（默认值已补全）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionProviderInput {
    pub base_url: String,
    pub credential: Option<String>,
    pub concurrency: u32,
    pub timeout_seconds: u32,
    pub max_image_edge: u32,
}

// ---------- 视图 ----------

/// LLM 提供方与它的状态（契约 `LlmProvider`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LlmProviderInfo {
    pub record: LlmProviderRecord,
    pub problem: Option<RemoteProviderProblem>,
    /// 与 `record.models` 一一对应：以该模型为自动填充主来源的类型
    pub used_by: Vec<Vec<ProposalKind>>,
}

/// 区域提供方与它的状态（契约 `RegionProvider`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegionProviderInfo {
    pub record: RegionProviderRecord,
    pub problem: Option<RemoteProviderProblem>,
    pub used_by: Vec<ProposalKind>,
}

/// 契约 `CredentialInfo`。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CredentialInfo {
    pub name: String,
    /// 按 type、name 排序
    pub used_by: Vec<ProviderRef>,
    pub updated_at: Timestamp,
}

/// 列出模型与测试的失败类别（契约 `LlmErrorKind` 与 `RegionErrorKind` 的并集）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RemoteFailureKind {
    Connect,
    Timeout,
    Tls,
    Blocked,
    Auth,
    CredentialMissing,
    NotFound,
    NotSupported,
    RateLimited,
    ServerError,
    BadResponse,
    JsonUnsupported,
    VisionUnsupported,
    Refused,
    ProtocolUnsupported,
    Rejected,
}

/// 契约 `LlmError` / `RegionError`。message 不含凭据的明文。
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct RemoteFailure {
    pub kind: RemoteFailureKind,
    pub status: Option<u16>,
    pub message: String,
}

impl RemoteFailure {
    fn new(kind: RemoteFailureKind, status: Option<u16>, message: impl Into<String>) -> Self {
        Self {
            kind,
            status,
            message: message.into(),
        }
    }

    fn credential_missing(name: &str) -> Self {
        Self::new(
            RemoteFailureKind::CredentialMissing,
            None,
            format!("credential {name} does not exist"),
        )
    }
}

/// 测试一个 LLM 模型的结果（契约 `LlmTestResult`，ok 由 error 推出）。
#[derive(Clone, Debug, PartialEq)]
pub struct LlmTestResult {
    pub latency_ms: f64,
    pub vision: Option<bool>,
    pub json: Option<bool>,
    pub error: Option<RemoteFailure>,
}

/// 测试区域提供方的结果（契约 `RegionTestResult`）。
#[derive(Clone, Debug, PartialEq)]
pub struct RegionTestResult {
    pub latency_ms: f64,
    pub info: Option<RegionInfo>,
    pub error: Option<RemoteFailure>,
}

/// 由提供方配置构造端点时的失败。
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum EndpointError {
    /// 引用的凭据不存在（标注任务把它当作提供方不可用）
    #[error("credential {0} does not exist")]
    CredentialMissing(String),
    #[error(transparent)]
    Secrets(#[from] SecretsError),
}

// ---------- 范围 ----------

const LLM_CONCURRENCY: std::ops::RangeInclusive<u32> = 1..=32;
const LLM_TIMEOUT: std::ops::RangeInclusive<u32> = 10..=600;
const REGION_CONCURRENCY: std::ops::RangeInclusive<u32> = 1..=16;
const REGION_TIMEOUT: std::ops::RangeInclusive<u32> = 5..=600;
const MAX_OUTPUT_TOKENS: std::ops::RangeInclusive<u32> = 256..=32768;
const IMAGE_EDGE: std::ops::RangeInclusive<u32> = 256..=4096;
/// 一个 LLM 提供方至多启用的模型数。
pub const MAX_LLM_MODELS: usize = 64;
const MAX_MODEL_ID_CHARS: usize = 200;
const MAX_REVISION_CHARS: usize = 100;

/// LLM 测试用的内置图像的边长；区域测试用 64×64（契约）。
const LLM_TEST_IMAGE: u32 = 256;
const REGION_TEST_IMAGE: u32 = 64;
/// 区域测试的查询。
const REGION_TEST_QUERY: &str = "object";

fn invalid(path: impl Into<String>, message: impl Into<String>) -> AppError {
    AppError::InvalidAt {
        path: path.into(),
        message: message.into(),
    }
}

fn in_range(
    v: u32,
    range: std::ops::RangeInclusive<u32>,
    path: impl Into<String>,
) -> AppResult<()> {
    if range.contains(&v) {
        Ok(())
    } else {
        Err(invalid(
            path,
            format!("must be in {}..={}", range.start(), range.end()),
        ))
    }
}

/// 引用的凭据名称的格式（是否存在另外检查）。
fn check_credential_name(name: Option<&str>, path: &str) -> AppResult<()> {
    match name {
        Some(n) if !valid_credential_name(n) => Err(invalid(
            path,
            "credential must match ^[a-z0-9][a-z0-9._-]{0,63}$",
        )),
        _ => Ok(()),
    }
}

/// 校验模型的参数（key 另外处理）；返回规范化之后的 model 与 revision。
fn check_model(
    m: &LlmModelInput,
    protocol: LlmProtocol,
    at: &str,
) -> AppResult<(String, Option<String>)> {
    let model = m.model.trim();
    if model.is_empty() || model.chars().count() > MAX_MODEL_ID_CHARS {
        return Err(invalid(
            format!("{at}.model"),
            "model must be 1-200 characters",
        ));
    }
    if !m.json_mode.supported_by(protocol) {
        return Err(invalid(
            format!("{at}.json_mode"),
            format!(
                "json_mode {} is not supported by the {} protocol",
                m.json_mode.as_str(),
                protocol.as_str()
            ),
        ));
    }
    in_range(
        m.max_output_tokens,
        MAX_OUTPUT_TOKENS,
        format!("{at}.max_output_tokens"),
    )?;
    in_range(m.max_image_edge, IMAGE_EDGE, format!("{at}.max_image_edge"))?;
    let revision = match m.revision.as_deref().map(str::trim) {
        Some(r) if r.chars().count() > MAX_REVISION_CHARS => {
            return Err(invalid(
                format!("{at}.revision"),
                "revision must be at most 100 characters",
            ));
        }
        Some("") | None => None,
        Some(r) => Some(r.to_string()),
    };
    Ok((model.to_string(), revision))
}

/// RemoteError → 列出模型与测试的失败。`listing` 时 404 / 405 为 not_supported，其它 4xx 为 bad_response。
fn failure(e: RemoteError, listing: bool) -> RemoteFailure {
    use RemoteFailureKind as K;
    match e {
        RemoteError::Unavailable {
            kind,
            status,
            message,
        } => {
            let k = match kind {
                UnavailableKind::Connect => K::Connect,
                UnavailableKind::Timeout => K::Timeout,
                UnavailableKind::Tls => K::Tls,
                UnavailableKind::Blocked => K::Blocked,
                UnavailableKind::RateLimited => K::RateLimited,
                UnavailableKind::Server => K::ServerError,
            };
            RemoteFailure::new(k, status, message)
        }
        RemoteError::Auth { status, message } => {
            RemoteFailure::new(K::Auth, (status != 0).then_some(status), message)
        }
        RemoteError::NotFound { status, message } if listing => {
            RemoteFailure::new(K::NotSupported, Some(status), message)
        }
        RemoteError::NotFound { status, message } => {
            RemoteFailure::new(K::NotFound, Some(status), message)
        }
        RemoteError::Rejected { status, message } if listing => {
            RemoteFailure::new(K::BadResponse, (status != 0).then_some(status), message)
        }
        RemoteError::Rejected { status, message } => {
            RemoteFailure::new(K::Rejected, (status != 0).then_some(status), message)
        }
        RemoteError::BadResponse(message) => RemoteFailure::new(K::BadResponse, None, message),
        RemoteError::ProtocolUnsupported(protocol) => RemoteFailure::new(
            K::ProtocolUnsupported,
            None,
            format!("unsupported protocol {protocol}"),
        ),
        RemoteError::Cancelled => RemoteFailure::new(K::Timeout, None, "the request was cancelled"),
    }
}

/// 内置的测试图：白底上一个红色圆形。
fn test_image(n: u32) -> RgbaImage {
    let c = f64::from(n) / 2.0;
    let r = f64::from(n) / 3.0;
    let mut pixels = Vec::with_capacity((n * n * 4) as usize);
    for y in 0..n {
        for x in 0..n {
            let (dx, dy) = (f64::from(x) + 0.5 - c, f64::from(y) + 0.5 - c);
            let rgb = if dx * dx + dy * dy <= r * r {
                [220, 30, 30]
            } else {
                [255, 255, 255]
            };
            pixels.extend_from_slice(&[rgb[0], rgb[1], rgb[2], 255]);
        }
    }
    RgbaImage {
        width: n,
        height: n,
        pixels,
    }
}

/// LLM 测试的提示词：要求一个固定的小 JSON 对象。
const TEST_PROMPT: &str = "This is a connection test. Look at the image and reply with only this JSON object and nothing else: {\"ok\": true, \"subject\": \"<what the image shows, at most 5 words>\"}";

fn test_schema() -> OutputSchema {
    OutputSchema {
        name: "connection_test".into(),
        schema: json!({
            "type": "object",
            "additionalProperties": false,
            "required": ["ok", "subject"],
            "properties": {
                "ok": {"type": "boolean"},
                "subject": {"type": "string"}
            }
        }),
    }
}

fn test_request(
    model: &str,
    json_mode: JsonMode,
    max_output_tokens: u32,
    edge: u32,
) -> ChatRequest {
    ChatRequest {
        model: model.to_string(),
        json_mode,
        schema: (json_mode == JsonMode::JsonSchema).then(test_schema),
        max_output_tokens,
        messages: vec![ChatMessage {
            role: Role::User,
            parts: vec![
                Part::Image {
                    image: Arc::new(test_image(LLM_TEST_IMAGE)),
                    max_edge: edge,
                },
                Part::Text(TEST_PROMPT.into()),
            ],
        }],
    }
}

/// 回复按标注时同一套宽容的规则解析（去掉 think 块与代码围栏，取第一个 JSON 对象），得到对象时为 true。
/// 只检查模型能否按所选的 json_mode 输出 JSON 对象，不检查对象的内容。
fn test_reply_ok(content: &str) -> bool {
    descrit_domain::prompt::lenient_json_object(content).is_some()
}

fn elapsed_ms(start: Instant) -> f64 {
    (start.elapsed().as_secs_f64() * 1000.0 * 1000.0).round() / 1000.0
}

fn new_cancel() -> Arc<AtomicBool> {
    Arc::new(AtomicBool::new(false))
}

impl App {
    // ---------- 端点 ----------

    fn secret_of(&self, credential: Option<&str>) -> Result<Option<Secret>, EndpointError> {
        match credential {
            None => Ok(None),
            Some(name) => match self.ports.secrets.get(name)? {
                Some(s) => Ok(Some(s)),
                None => Err(EndpointError::CredentialMissing(name.to_string())),
            },
        }
    }

    /// 由 LLM 提供方的配置构造端点：并发上限的 key 为 `llm:<名称>`（同一提供方下的全部模型共用）。
    pub fn llm_endpoint(
        &self,
        p: &LlmProviderRecord,
        retry: bool,
    ) -> Result<LlmEndpoint, EndpointError> {
        Ok(LlmEndpoint {
            protocol: p.protocol,
            base_url: p.base_url.clone(),
            secret: self.secret_of(p.credential.as_deref())?,
            timeout: Duration::from_secs(u64::from(p.timeout_seconds)),
            limiter: Some(Limiter {
                key: format!("llm:{}", p.name),
                permits: p.concurrency,
                version: p.updated_at.unix_millis(),
            }),
            retry,
        })
    }

    /// 由区域提供方的配置构造端点：并发上限的 key 为 `region:<名称>`。
    pub fn region_endpoint(
        &self,
        p: &RegionProviderRecord,
        retry: bool,
    ) -> Result<RegionEndpoint, EndpointError> {
        Ok(RegionEndpoint {
            base_url: p.base_url.clone(),
            secret: self.secret_of(p.credential.as_deref())?,
            timeout: Duration::from_secs(u64::from(p.timeout_seconds)),
            limiter: Some(Limiter {
                key: format!("region:{}", p.name),
                permits: p.concurrency,
                version: p.updated_at.unix_millis(),
            }),
            retry,
        })
    }

    pub(crate) fn remote_guard(&self) -> std::sync::MutexGuard<'_, ()> {
        self.remote_writes.lock().unwrap_or_else(|p| p.into_inner())
    }

    /// 提供方对凭据的引用（凭据名, 提供方）。读完即结束事务。
    fn credential_refs(&self) -> AppResult<Vec<(String, ProviderRef)>> {
        let mut tx = self.ports.store.begin()?;
        credential_refs(tx.as_mut())
    }

    pub(crate) fn problem_of(
        &self,
        credential: Option<&str>,
    ) -> AppResult<Option<RemoteProviderProblem>> {
        Ok(match credential {
            Some(name) if self.ports.secrets.get(name)?.is_none() => {
                Some(RemoteProviderProblem::CredentialMissing)
            }
            _ => None,
        })
    }

    fn base_url(&self, raw: &str, path: &str) -> AppResult<String> {
        if raw.trim().is_empty() || raw.len() > 2000 {
            return Err(invalid(path, "base_url must be 1-2000 characters"));
        }
        self.ports
            .endpoints
            .base_url(raw)
            .map_err(|m| invalid(path, m))
    }

    // ---------- 凭据 ----------

    /// 凭据与引用它们的提供方，按名称升序。
    pub fn credentials(&self) -> AppResult<Vec<CredentialInfo>> {
        let refs = self.credential_refs()?;
        Ok(self
            .ports
            .secrets
            .list()?
            .into_iter()
            .map(|m| CredentialInfo {
                used_by: refs_to(&refs, &m.name),
                name: m.name,
                updated_at: m.updated_at,
            })
            .collect())
    }

    /// 新建或替换凭据；返回凭据与是否为新建。
    pub fn put_credential(&self, name: &str, secret: &str) -> AppResult<(CredentialInfo, bool)> {
        if !valid_credential_name(name) {
            return Err(invalid(
                "name",
                "credential name must match ^[a-z0-9][a-z0-9._-]{0,63}$",
            ));
        }
        let secret = Secret::new(normalize_secret(secret).map_err(|m| invalid("secret", m))?);
        let now = self.ports.clock.now();
        // 提供方与凭据的修改都持有 remote_guard，读出的引用在写文件时仍然成立；写事务只用来读引用，
        // 在写凭据文件（含 fsync）之前结束，不占着数据库的写锁做文件 I/O
        let _guard = self.remote_guard();
        let refs = self.credential_refs()?;
        let created = self.ports.secrets.put(name, &secret, now)?;
        let used_by = refs_to(&refs, name);
        self.publish(Event::CredentialsChanged);
        // 引用它而原先缺少凭据的提供方恢复
        if created {
            if used_by.iter().any(|r| r.kind == ProviderType::Llm) {
                self.publish(Event::LlmProvidersChanged);
            }
            if used_by.iter().any(|r| r.kind == ProviderType::Region) {
                self.publish(Event::RegionProvidersChanged);
            }
        }
        tracing::info!(credential = name, created, "credential saved");
        Ok((
            CredentialInfo {
                name: name.to_string(),
                used_by,
                updated_at: now,
            },
            created,
        ))
    }

    /// 删除凭据：被提供方引用时 409（details.used_by）。
    pub fn delete_credential(&self, name: &str) -> AppResult<()> {
        let not_found = || AppError::NotFound(format!("credential {name}"));
        if !valid_credential_name(name) {
            return Err(not_found());
        }
        let _guard = self.remote_guard();
        let refs = self.credential_refs()?;
        let used_by = refs_to(&refs, name);
        if self.ports.secrets.get(name)?.is_none() {
            return Err(not_found());
        }
        if !used_by.is_empty() {
            return Err(AppError::ConflictWith {
                message: format!("credential {name} is used by providers"),
                details: ConflictDetails::UsedByProviders(used_by),
            });
        }
        self.ports.secrets.delete(name)?;
        self.publish(Event::CredentialsChanged);
        tracing::info!(credential = name, "credential deleted");
        Ok(())
    }

    // ---------- LLM 提供方 ----------

    fn llm_info(
        &self,
        record: LlmProviderRecord,
        nl_source: Option<&str>,
    ) -> AppResult<LlmProviderInfo> {
        let used_by = record
            .models
            .iter()
            .map(|m| {
                if nl_source == Some(llm_provider_id(&record.name, &m.key).as_str()) {
                    vec![ProposalKind::Nl]
                } else {
                    Vec::new()
                }
            })
            .collect();
        Ok(LlmProviderInfo {
            problem: self.problem_of(record.credential.as_deref())?,
            used_by,
            record,
        })
    }

    /// 全部 LLM 提供方，按名称升序。
    pub fn llm_providers(&self) -> AppResult<Vec<LlmProviderInfo>> {
        let mut tx = self.ports.store.begin()?;
        let autofill = read_autofill(tx.as_mut())?;
        let records = tx.llm_providers()?;
        drop(tx);
        records
            .into_iter()
            .map(|r| self.llm_info(r, autofill.nl.as_deref()))
            .collect()
    }

    /// 新建或整体替换 LLM 提供方；返回提供方与是否为新建。
    pub fn put_llm_provider(
        &self,
        name: &str,
        input: LlmProviderInput,
    ) -> AppResult<(LlmProviderInfo, bool)> {
        if !valid_provider_name(name) {
            return Err(invalid(
                "name",
                "provider name must match ^[a-z0-9][a-z0-9._-]{0,63}$ and must not be models or test",
            ));
        }
        let base_url = self.base_url(&input.base_url, "base_url")?;
        check_credential_name(input.credential.as_deref(), "credential")?;
        in_range(input.concurrency, LLM_CONCURRENCY, "concurrency")?;
        in_range(input.timeout_seconds, LLM_TIMEOUT, "timeout_seconds")?;
        if input.models.len() > MAX_LLM_MODELS {
            return Err(invalid(
                "models",
                format!("at most {MAX_LLM_MODELS} models"),
            ));
        }
        // 先校验参数与显式的 key，再为没有 key 的模型推导
        let mut checked = Vec::with_capacity(input.models.len());
        let mut taken: Vec<String> = Vec::new();
        for (i, m) in input.models.iter().enumerate() {
            let at = format!("models[{i}]");
            let (model, revision) = check_model(m, input.protocol, &at)?;
            if let Some(k) = &m.key {
                if !valid_slug(k) {
                    return Err(invalid(
                        format!("{at}.key"),
                        "key must match ^[a-z0-9][a-z0-9._-]{0,63}$",
                    ));
                }
                if taken.contains(k) {
                    return Err(invalid(format!("{at}.key"), format!("duplicate key {k}")));
                }
                taken.push(k.clone());
            }
            checked.push((m, model, revision));
        }

        let now = self.ports.clock.now();
        let _guard = self.remote_guard();
        let mut tx = self.ports.store.begin()?;
        if let Some(c) = &input.credential
            && self.ports.secrets.get(c)?.is_none()
        {
            return Err(invalid(
                "credential",
                format!("credential {c} does not exist"),
            ));
        }
        let autofill = read_autofill(tx.as_mut())?;
        let old = tx.llm_provider(name)?;
        // 不带 key 的是新增的模型：推导的 key 不与这次列出的、也不与原有的（包括这次移除的）重复
        if let Some(old) = &old {
            taken.extend(old.models.iter().map(|m| m.key.clone()));
        }
        let mut models: Vec<LlmModelRecord> = Vec::with_capacity(checked.len());
        for (m, model, revision) in checked {
            let key = match &m.key {
                Some(k) => k.clone(),
                None => {
                    let k = derive_model_key(&model, &taken);
                    taken.push(k.clone());
                    k
                }
            };
            models.push(LlmModelRecord {
                key,
                model,
                json_mode: m.json_mode,
                max_output_tokens: m.max_output_tokens,
                max_image_edge: m.max_image_edge,
                revision,
            });
        }
        models.sort_by(|a, b| a.key.cmp(&b.key));
        if let (Some(old), Some(nl)) = (&old, autofill.nl.as_deref()) {
            let removed_source = old.models.iter().any(|m| {
                llm_provider_id(name, &m.key) == nl && !models.iter().any(|n| n.key == m.key)
            });
            if removed_source {
                return Err(AppError::ConflictWith {
                    message: format!(
                        "a removed model of provider {name} is the autofill source for nl"
                    ),
                    details: ConflictDetails::UsedByKinds(vec![ProposalKind::Nl]),
                });
            }
        }
        let record = LlmProviderRecord {
            name: name.to_string(),
            protocol: input.protocol,
            base_url,
            credential: input.credential,
            concurrency: input.concurrency,
            timeout_seconds: input.timeout_seconds,
            models,
            created_at: old.as_ref().map_or(now, |o| o.created_at),
            updated_at: now,
        };
        tx.put_llm_provider(&record)?;
        tx.commit()?;
        let credential_changed = old.as_ref().map_or(record.credential.is_some(), |o| {
            o.credential != record.credential
        });
        self.publish(Event::LlmProvidersChanged);
        if credential_changed {
            self.publish(Event::CredentialsChanged);
        }
        tracing::info!(
            provider = name,
            models = record.models.len(),
            "llm provider saved"
        );
        Ok((
            self.llm_info(record, autofill.nl.as_deref())?,
            old.is_none(),
        ))
    }

    /// 删除 LLM 提供方：某个模型是自动填充主来源时 409（details.used_by）。
    pub fn delete_llm_provider(&self, name: &str) -> AppResult<()> {
        let not_found = || AppError::NotFound(format!("llm provider {name}"));
        if !valid_provider_name(name) {
            return Err(not_found());
        }
        let _guard = self.remote_guard();
        let mut tx = self.ports.store.begin()?;
        let Some(old) = tx.llm_provider(name)? else {
            return Err(not_found());
        };
        let autofill = read_autofill(tx.as_mut())?;
        if let Some(nl) = autofill.nl.as_deref()
            && old
                .models
                .iter()
                .any(|m| llm_provider_id(name, &m.key) == nl)
        {
            return Err(AppError::ConflictWith {
                message: format!("a model of provider {name} is the autofill source for nl"),
                details: ConflictDetails::UsedByKinds(vec![ProposalKind::Nl]),
            });
        }
        tx.delete_llm_provider(name)?;
        tx.commit()?;
        self.publish(Event::LlmProvidersChanged);
        if old.credential.is_some() {
            self.publish(Event::CredentialsChanged);
        }
        tracing::info!(provider = name, "llm provider deleted");
        Ok(())
    }

    /// 校验 LLM 端点的参数（`prefix` 为 details.path 的前缀，如 `endpoint.`）。
    fn llm_endpoint_input(
        &self,
        input: &LlmEndpointInput,
        prefix: &str,
    ) -> AppResult<(String, Duration)> {
        let base_url = self.base_url(&input.base_url, &format!("{prefix}base_url"))?;
        check_credential_name(input.credential.as_deref(), &format!("{prefix}credential"))?;
        in_range(
            input.timeout_seconds,
            LLM_TIMEOUT,
            format!("{prefix}timeout_seconds"),
        )?;
        Ok((
            base_url,
            Duration::from_secs(u64::from(input.timeout_seconds)),
        ))
    }

    /// 不保存的端点（列出模型与测试用）：不重试、不排队。凭据不存在时为 Err(credential_missing)。
    fn unsaved_llm_endpoint(
        &self,
        input: &LlmEndpointInput,
        prefix: &str,
    ) -> AppResult<Result<LlmEndpoint, RemoteFailure>> {
        let (base_url, timeout) = self.llm_endpoint_input(input, prefix)?;
        let secret = match self.secret_of(input.credential.as_deref()) {
            Ok(s) => s,
            Err(EndpointError::CredentialMissing(n)) => {
                return Ok(Err(RemoteFailure::credential_missing(&n)));
            }
            Err(EndpointError::Secrets(e)) => return Err(e.into()),
        };
        Ok(Ok(LlmEndpoint {
            protocol: input.protocol,
            base_url,
            secret,
            timeout,
            limiter: None,
            retry: false,
        }))
    }

    /// 列出端点上的模型（同步，不保存，不重试）。端点一侧的失败为 Ok(Err(..))。
    pub fn list_llm_models(
        &self,
        input: &LlmEndpointInput,
    ) -> AppResult<Result<Vec<ModelListing>, RemoteFailure>> {
        let ep = match self.unsaved_llm_endpoint(input, "")? {
            Ok(ep) => ep,
            Err(f) => return Ok(Err(f)),
        };
        let result = self.ports.llm.list_models(&ep, &new_cancel());
        if let Err(e) = &result {
            tracing::info!(protocol = input.protocol.as_str(), error = %e, "listing endpoint models failed");
        }
        Ok(result.map_err(|e| failure(e, true)))
    }

    /// 测试一个模型（同步，不保存，不重试）：带测试图像请求一个固定的小 JSON 对象；请求被以 4xx 拒绝时
    /// 不带 JSON 模式重发一次，以区分不支持 JSON 模式与不支持图像输入。
    pub fn test_llm_model(
        &self,
        endpoint: &LlmEndpointInput,
        model: &LlmModelInput,
    ) -> AppResult<LlmTestResult> {
        let start = Instant::now();
        let (model_id, _) = check_model(model, endpoint.protocol, "model")?;
        let ep = match self.unsaved_llm_endpoint(endpoint, "endpoint.")? {
            Ok(ep) => ep,
            Err(f) => {
                return Ok(LlmTestResult {
                    latency_ms: elapsed_ms(start),
                    vision: None,
                    json: None,
                    error: Some(f),
                });
            }
        };
        let cancel = new_cancel();
        let ask = |mode: JsonMode| {
            self.ports.llm.chat(
                &ep,
                &test_request(
                    &model_id,
                    mode,
                    model.max_output_tokens,
                    model.max_image_edge,
                ),
                // 测试不保存调用记录
                &mut CallLog::new(),
                &cancel,
            )
        };
        let done = |vision: Option<bool>, json: Option<bool>, error: Option<RemoteFailure>| {
            LlmTestResult {
                latency_ms: elapsed_ms(start),
                vision,
                json,
                error,
            }
        };
        let json_unsupported =
            |message: &str| RemoteFailure::new(RemoteFailureKind::JsonUnsupported, None, message);
        let result = match ask(model.json_mode) {
            Ok(reply) => {
                if reply.finish == Finish::Refused {
                    done(
                        Some(true),
                        None,
                        Some(RemoteFailure::new(
                            RemoteFailureKind::Refused,
                            None,
                            "the model refused to answer",
                        )),
                    )
                } else if test_reply_ok(&reply.content) {
                    done(Some(true), Some(true), None)
                } else {
                    let message = if reply.finish == Finish::Truncated {
                        "the reply was cut off at max_output_tokens and contains no JSON object"
                    } else {
                        "the reply does not contain the requested JSON object"
                    };
                    done(Some(true), Some(false), Some(json_unsupported(message)))
                }
            }
            Err(RemoteError::Rejected { status, message }) => {
                let vision_unsupported = |status: u16, message: String| {
                    RemoteFailure::new(
                        RemoteFailureKind::VisionUnsupported,
                        (status != 0).then_some(status),
                        message,
                    )
                };
                if model.json_mode == JsonMode::None {
                    done(Some(false), None, Some(vision_unsupported(status, message)))
                } else {
                    match ask(JsonMode::None) {
                        Ok(_) => done(
                            Some(true),
                            Some(false),
                            Some(RemoteFailure::new(
                                RemoteFailureKind::JsonUnsupported,
                                (status != 0).then_some(status),
                                format!(
                                    "the request with json_mode {} was rejected: {message}",
                                    model.json_mode.as_str()
                                ),
                            )),
                        ),
                        Err(RemoteError::Rejected { status, message }) => {
                            done(Some(false), None, Some(vision_unsupported(status, message)))
                        }
                        Err(e) => done(None, None, Some(failure(e, false))),
                    }
                }
            }
            Err(e) => done(None, None, Some(failure(e, false))),
        };
        tracing::info!(
            protocol = endpoint.protocol.as_str(),
            ok = result.error.is_none(),
            error = ?result.error.as_ref().map(|e| e.kind),
            "llm model test finished"
        );
        Ok(result)
    }

    // ---------- 区域提供方 ----------

    fn region_info(
        &self,
        record: RegionProviderRecord,
        items_source: Option<&str>,
    ) -> AppResult<RegionProviderInfo> {
        let used_by = if items_source == Some(region_provider_id(&record.name).as_str()) {
            vec![ProposalKind::Items]
        } else {
            Vec::new()
        };
        Ok(RegionProviderInfo {
            problem: self.problem_of(record.credential.as_deref())?,
            used_by,
            record,
        })
    }

    /// 全部区域提供方，按名称升序。
    pub fn region_providers(&self) -> AppResult<Vec<RegionProviderInfo>> {
        let mut tx = self.ports.store.begin()?;
        let autofill = read_autofill(tx.as_mut())?;
        let records = tx.region_providers()?;
        drop(tx);
        records
            .into_iter()
            .map(|r| self.region_info(r, autofill.items.as_deref()))
            .collect()
    }

    fn check_region_input(&self, input: &RegionProviderInput) -> AppResult<String> {
        let base_url = self.base_url(&input.base_url, "base_url")?;
        check_credential_name(input.credential.as_deref(), "credential")?;
        in_range(input.concurrency, REGION_CONCURRENCY, "concurrency")?;
        in_range(input.timeout_seconds, REGION_TIMEOUT, "timeout_seconds")?;
        in_range(input.max_image_edge, IMAGE_EDGE, "max_image_edge")?;
        Ok(base_url)
    }

    /// 新建或整体替换区域提供方（保存时不连接提供方）；返回提供方与是否为新建。
    pub fn put_region_provider(
        &self,
        name: &str,
        input: RegionProviderInput,
    ) -> AppResult<(RegionProviderInfo, bool)> {
        if !valid_provider_name(name) {
            return Err(invalid(
                "name",
                "provider name must match ^[a-z0-9][a-z0-9._-]{0,63}$ and must not be models or test",
            ));
        }
        let base_url = self.check_region_input(&input)?;
        let now = self.ports.clock.now();
        let _guard = self.remote_guard();
        let mut tx = self.ports.store.begin()?;
        if let Some(c) = &input.credential
            && self.ports.secrets.get(c)?.is_none()
        {
            return Err(invalid(
                "credential",
                format!("credential {c} does not exist"),
            ));
        }
        let autofill = read_autofill(tx.as_mut())?;
        let old = tx.region_provider(name)?;
        let record = RegionProviderRecord {
            name: name.to_string(),
            base_url,
            credential: input.credential,
            concurrency: input.concurrency,
            timeout_seconds: input.timeout_seconds,
            max_image_edge: input.max_image_edge,
            created_at: old.as_ref().map_or(now, |o| o.created_at),
            updated_at: now,
        };
        tx.put_region_provider(&record)?;
        tx.commit()?;
        let credential_changed = old.as_ref().map_or(record.credential.is_some(), |o| {
            o.credential != record.credential
        });
        self.publish(Event::RegionProvidersChanged);
        if credential_changed {
            self.publish(Event::CredentialsChanged);
        }
        tracing::info!(provider = name, "region provider saved");
        Ok((
            self.region_info(record, autofill.items.as_deref())?,
            old.is_none(),
        ))
    }

    /// 删除区域提供方：是自动填充主来源时 409（details.used_by）。
    pub fn delete_region_provider(&self, name: &str) -> AppResult<()> {
        let not_found = || AppError::NotFound(format!("region provider {name}"));
        if !valid_provider_name(name) {
            return Err(not_found());
        }
        let _guard = self.remote_guard();
        let mut tx = self.ports.store.begin()?;
        let Some(old) = tx.region_provider(name)? else {
            return Err(not_found());
        };
        let autofill = read_autofill(tx.as_mut())?;
        if autofill.items.as_deref() == Some(region_provider_id(name).as_str()) {
            return Err(AppError::ConflictWith {
                message: format!("region provider {name} is the autofill source for items"),
                details: ConflictDetails::UsedByKinds(vec![ProposalKind::Items]),
            });
        }
        tx.delete_region_provider(name)?;
        tx.commit()?;
        self.publish(Event::RegionProvidersChanged);
        if old.credential.is_some() {
            self.publish(Event::CredentialsChanged);
        }
        tracing::info!(provider = name, "region provider deleted");
        Ok(())
    }

    /// 测试区域提供方（同步，不保存，不重试）：`/info` 与一次 `locate`（内置的 64×64 测试图，一个 custom 查询
    /// `object`）；查询的结果为 ok 或 empty 都算通过。
    pub fn test_region_provider(&self, input: &RegionProviderInput) -> AppResult<RegionTestResult> {
        let start = Instant::now();
        let base_url = self.check_region_input(input)?;
        let done = |info: Option<RegionInfo>, error: Option<RemoteFailure>| RegionTestResult {
            latency_ms: elapsed_ms(start),
            info,
            error,
        };
        let secret = match self.secret_of(input.credential.as_deref()) {
            Ok(s) => s,
            Err(EndpointError::CredentialMissing(n)) => {
                return Ok(done(None, Some(RemoteFailure::credential_missing(&n))));
            }
            Err(EndpointError::Secrets(e)) => return Err(e.into()),
        };
        let ep = RegionEndpoint {
            base_url,
            secret,
            timeout: Duration::from_secs(u64::from(input.timeout_seconds)),
            limiter: None,
            retry: false,
        };
        let cancel = new_cancel();
        let info = match self.ports.region.info(&ep, &cancel) {
            Ok(info) => info,
            Err(e) => return Ok(done(None, Some(failure(e, false)))),
        };
        let edge = info
            .max_image_edge
            .map_or(input.max_image_edge, |m| m.min(input.max_image_edge));
        let query = RegionQuery {
            id: "q1".into(),
            text: REGION_TEST_QUERY.into(),
            kind: RegionQueryKind::Custom,
        };
        let result = match self.ports.region.locate(
            &ep,
            &test_image(REGION_TEST_IMAGE),
            edge,
            std::slice::from_ref(&query),
            1,
            &mut CallLog::new(),
            &cancel,
        ) {
            Ok(call) => match call.reply.results.iter().find(|r| r.id == query.id) {
                Some(r) if matches!(r.status, RegionStatus::Ok | RegionStatus::Empty) => {
                    done(Some(info), None)
                }
                Some(r) => done(
                    Some(info),
                    Some(RemoteFailure::new(
                        RemoteFailureKind::BadResponse,
                        None,
                        format!(
                            "the test query failed: {}",
                            r.message.as_deref().unwrap_or("no message")
                        ),
                    )),
                ),
                None => done(
                    Some(info),
                    Some(RemoteFailure::new(
                        RemoteFailureKind::BadResponse,
                        None,
                        "the reply has no valid result for the test query",
                    )),
                ),
            },
            Err(e) => done(Some(info), Some(failure(e, false))),
        };
        tracing::info!(
            ok = result.error.is_none(),
            error = ?result.error.as_ref().map(|e| e.kind),
            "region provider test finished"
        );
        Ok(result)
    }
}

/// 全部提供方引用的凭据：(凭据名称, 引用)。
fn credential_refs(tx: &mut dyn Tx) -> AppResult<Vec<(String, ProviderRef)>> {
    let mut out = Vec::new();
    for p in tx.llm_providers()? {
        if let Some(c) = p.credential {
            out.push((
                c,
                ProviderRef {
                    kind: ProviderType::Llm,
                    name: p.name,
                },
            ));
        }
    }
    for p in tx.region_providers()? {
        if let Some(c) = p.credential {
            out.push((
                c,
                ProviderRef {
                    kind: ProviderType::Region,
                    name: p.name,
                },
            ));
        }
    }
    Ok(out)
}

/// 引用 `name` 的提供方，按 type、name 排序。
fn refs_to(refs: &[(String, ProviderRef)], name: &str) -> Vec<ProviderRef> {
    let mut v: Vec<ProviderRef> = refs
        .iter()
        .filter(|(c, _)| c == name)
        .map(|(_, r)| r.clone())
        .collect();
    v.sort();
    v
}
