//! LLM 的 mock：OpenAI 兼容与 Anthropic 两种协议。
//!
//! 路由（`{base}` 为 [`MockLlm::base_url`]）：
//! - OpenAI：`{base}/openai/v1/chat/completions`、`{base}/openai/v1/models`（base_url 填 `{base}/openai/v1`）；
//!   也接受 `{base}/v1/chat/completions` 与 `{base}/v1/models`（base_url 填 `{base}/v1`）；
//! - Anthropic：`{base}/anthropic/v1/messages`、`{base}/anthropic/v1/models`（base_url 填 `{base}/anthropic`）；
//!   也接受 `{base}/v1/messages`，以及带 `anthropic-version` 请求头的 `{base}/v1/models`（base_url 填 `{base}`）；
//! - `{base}/status/<code>/…`：任何请求都返回该状态（200–599）与一个 JSON 错误体，用于测试状态的分类。
//!
//! 校验请求的形态，不对时返回 400 并记入 [`MockStats::shape_errors`]：
//! - OpenAI：不带 `x-api-key`、`anthropic-version`；`model`、正整数的 `max_tokens`；`stream` 缺少或为 false；
//!   没有 temperature、top_p、top_k、seed、`max_completion_tokens`；最后一条消息是 user；图像只在 user 消息中，
//!   为 `image_url` 部件，只有 `url`（没有 `detail`），是 `data:image/jpeg;base64,` 的 URL；`response_format` 为
//!   `{type: json_object}` 或 `{type: json_schema, json_schema: {name, strict: true, schema}}`（name 合乎
//!   `^[A-Za-z0-9_-]{1,64}$`），其它位置没有 schema；
//! - Anthropic：`anthropic-version` 为 [`crate::ANTHROPIC_VERSION`]，不带 `Authorization`；`model`、正整数的
//!   `max_tokens`；没有 temperature、top_p、top_k、`response_format`、`output_format`；消息的角色只有
//!   user 与 assistant，最后一条是 user；消息与文字块不为空（不只是空白）；图像块只在 user 消息中、排在文字块之前，为
//!   `{type: image, source: {type: base64, media_type: image/jpeg, data}}`；`output_config` 只有
//!   `format: {type: json_schema, schema}`。
//!
//! 配置了 `api_key` 时校验鉴权头（OpenAI `Authorization: Bearer`，Anthropic `x-api-key`），不符时 401，
//! 错误信息中回显收到的值（像一些真实服务那样），用来测试客户端把它替换为 `***`。
//!
//! 回复：模型名选择提供方级的行为（[`LlmBehavior`]），第一张图片的颜色选择内容的场景（[`LlmScenario`]）。
//! Anthropic 的回复以一个 thinking 块开头，文字分成两个 text 块。用量按请求体与内容的长度估算。
//! 思考链：`mock/reasoning` 时 OpenAI 的 message 带 `reasoning_content`（另有一个不同的 `reasoning`，前者优先），
//! Anthropic 的回复以两个 thinking 块与一个 redacted_thinking 块开头；内联的 `<think>…</think>` 见
//! [`LlmScenario::ThinkBlock`]。

use std::collections::HashSet;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use serde_json::{Map, Value, json};

use super::scenario::{LlmScenario, NON_UTF8_MARK, llm_content};
use super::{MockStats, Server, error, jpeg_top_left, lock, record, respond};
use crate::ANTHROPIC_VERSION;

/// 提供方级的行为，按请求中的模型名选择（未知的模型名为默认行为）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum LlmBehavior {
    /// `mock/default`：正常回复
    Default,
    /// `mock/slow-500ms`：延迟 500 ms 后正常回复
    Slow,
    /// `mock/hang`：不返回（10 分钟后 504），直到客户端断开或服务器关闭
    Hang,
    /// `mock/429-once`：同一个 mock 中第一次 429（`Retry-After: 3`），之后正常
    RateLimitedOnce,
    /// `mock/429-long`：总是 429（`Retry-After: 120`，超过客户端遵从的上限）
    RateLimited,
    /// `mock/500`：总是 500
    ServerError,
    /// `mock/529`：总是 529（overloaded）
    Overloaded,
    /// `mock/auth`：总是 401（回显收到的凭据）
    Unauthorized,
    /// `mock/no-json-mode`：请求结构化输出（OpenAI `response_format`、Anthropic `output_config.format`）时 400
    NoJsonMode,
    /// `mock/refuse`：拒绝回答（OpenAI `message.refusal`，Anthropic `stop_reason: refusal`）
    Refuse,
    /// `mock/truncate`：只有一半内容（OpenAI `finish_reason: length`，Anthropic `stop_reason: max_tokens`）
    Truncate,
    /// `mock/content-filter`：OpenAI `finish_reason: content_filter`（Anthropic 同 `Refuse`）
    ContentFilter,
    /// `mock/reasoning`：正常回复，另带思考链（OpenAI `reasoning_content`，Anthropic 多个 thinking 块）
    Reasoning,
}

impl LlmBehavior {
    pub const ALL: [LlmBehavior; 13] = [
        Self::Default,
        Self::Slow,
        Self::Hang,
        Self::RateLimitedOnce,
        Self::RateLimited,
        Self::ServerError,
        Self::Overloaded,
        Self::Unauthorized,
        Self::NoJsonMode,
        Self::Refuse,
        Self::Truncate,
        Self::ContentFilter,
        Self::Reasoning,
    ];

    /// 选择这个行为的模型名。
    pub fn model(self) -> &'static str {
        match self {
            Self::Default => "mock/default",
            Self::Slow => "mock/slow-500ms",
            Self::Hang => "mock/hang",
            Self::RateLimitedOnce => "mock/429-once",
            Self::RateLimited => "mock/429-long",
            Self::ServerError => "mock/500",
            Self::Overloaded => "mock/529",
            Self::Unauthorized => "mock/auth",
            Self::NoJsonMode => "mock/no-json-mode",
            Self::Refuse => "mock/refuse",
            Self::Truncate => "mock/truncate",
            Self::ContentFilter => "mock/content-filter",
            Self::Reasoning => "mock/reasoning",
        }
    }

    pub fn from_model(model: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|b| b.model() == model)
            .unwrap_or(Self::Default)
    }
}

/// LLM mock 的选项。
#[derive(Clone, Debug)]
pub struct MockLlmOptions {
    /// 0：随机端口
    pub port: u16,
    /// Some：要求这个凭据
    pub api_key: Option<String>,
    /// Anthropic 模型列表每页至多的数量（与请求的 `limit` 取较小者），默认 20：mock 的模型多于一页
    pub page_size: usize,
}

impl Default for MockLlmOptions {
    fn default() -> Self {
        Self {
            port: 0,
            api_key: None,
            page_size: 20,
        }
    }
}

struct LlmState {
    stats: Arc<MockStats>,
    options: MockLlmOptions,
    /// 已经返回过一次 429 的模型（`mock/429-once`）
    limited_once: Mutex<HashSet<String>>,
    next_id: AtomicU64,
}

impl LlmState {
    fn reject(&self, reason: String) -> Response {
        let r = error(400, "invalid_request_error", &reason, &[]);
        self.stats.shape_error(reason);
        r
    }
}

/// LLM 的 mock 服务器（drop 时关闭）。
pub struct MockLlm {
    server: Server,
    state: Arc<LlmState>,
}

impl MockLlm {
    /// 随机端口，不要求凭据。
    pub fn start() -> std::io::Result<Self> {
        Self::start_with(MockLlmOptions::default())
    }

    pub fn start_with(options: MockLlmOptions) -> std::io::Result<Self> {
        let port = options.port;
        let state = Arc::new(LlmState {
            stats: Arc::new(MockStats::default()),
            options,
            limited_once: Mutex::new(HashSet::new()),
            next_id: AtomicU64::new(1),
        });
        let router = Router::new()
            .fallback(handle)
            .with_state(state.clone())
            .layer(DefaultBodyLimit::max(64 << 20));
        Ok(Self {
            server: Server::start(port, router)?,
            state,
        })
    }

    /// `http://127.0.0.1:<port>`
    pub fn base_url(&self) -> String {
        self.server.base_url()
    }

    /// OpenAI 协议的 base_url：`{base}/openai/v1`。
    pub fn openai_base_url(&self) -> String {
        format!("{}/openai/v1", self.base_url())
    }

    /// Anthropic 协议的 base_url：`{base}/anthropic`。
    pub fn anthropic_base_url(&self) -> String {
        format!("{}/anthropic", self.base_url())
    }

    /// 返回给定状态的 base_url：`{base}/status/<code>`（OpenAI 的路径接在其后）。
    pub fn status_base_url(&self, status: u16) -> String {
        format!("{}/status/{status}", self.base_url())
    }

    pub fn stats(&self) -> &MockStats {
        &self.state.stats
    }

    /// 清空统计与 `mock/429-once` 的状态。
    pub fn reset(&self) {
        self.state.stats.reset();
        lock(&self.state.limited_once).clear();
    }

    /// 模型列表中的全部模型 id（升序、去重）：各行为的模型名与 30 个 `mock/extra-NN`。
    pub fn model_ids() -> Vec<String> {
        let mut ids = all_models();
        ids.sort();
        ids.dedup();
        ids
    }
}

fn all_models() -> Vec<String> {
    LlmBehavior::ALL
        .iter()
        .map(|b| b.model().to_string())
        .chain((1..=30).map(|i| format!("mock/extra-{i:02}")))
        .collect()
}

async fn handle(
    State(state): State<Arc<LlmState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let flight = state.stats.begin(record(&method, &uri, &headers, &body));
    let response = route(&state, &method, &uri, &headers, &body).await;
    flight.done(response.status().as_u16());
    response
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Endpoint {
    OpenAiChat,
    OpenAiModels,
    AnthropicMessages,
    AnthropicModels,
}

async fn route(
    state: &LlmState,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    let path = uri.path();
    if let Some(rest) = path.strip_prefix("/status/") {
        let code = rest.split('/').next().unwrap_or("");
        return match code.parse::<u16>() {
            Ok(c) if (200..=599).contains(&c) => {
                error(c, "mock_status", &format!("mock status {c}"), &[])
            }
            _ => error(404, "not_found_error", "unknown mock status", &[]),
        };
    }
    let endpoint = match path {
        "/openai/v1/chat/completions" | "/v1/chat/completions" => Endpoint::OpenAiChat,
        "/openai/v1/models" => Endpoint::OpenAiModels,
        "/anthropic/v1/messages" | "/v1/messages" => Endpoint::AnthropicMessages,
        "/anthropic/v1/models" => Endpoint::AnthropicModels,
        "/v1/models" if headers.contains_key("anthropic-version") => Endpoint::AnthropicModels,
        "/v1/models" => Endpoint::OpenAiModels,
        _ => return error(404, "not_found_error", &format!("no route for {path}"), &[]),
    };
    let expected = match endpoint {
        Endpoint::OpenAiChat | Endpoint::AnthropicMessages => Method::POST,
        Endpoint::OpenAiModels | Endpoint::AnthropicModels => Method::GET,
    };
    if *method != expected {
        return error(405, "invalid_request_error", "method not allowed", &[]);
    }
    let anthropic = matches!(
        endpoint,
        Endpoint::AnthropicMessages | Endpoint::AnthropicModels
    );
    if let Err(reason) = header_shape(headers, anthropic, expected == Method::POST) {
        return state.reject(reason);
    }
    let presented = presented_key(headers, anthropic);
    if let Some(key) = &state.options.api_key
        && presented != *key
    {
        return unauthorized(&presented);
    }
    match endpoint {
        Endpoint::OpenAiChat => match validate_openai(body) {
            Ok(input) => chat(state, input, &presented, body.len(), false).await,
            Err(reason) => state.reject(reason),
        },
        Endpoint::AnthropicMessages => match validate_anthropic(body) {
            Ok(input) => chat(state, input, &presented, body.len(), true).await,
            Err(reason) => state.reject(reason),
        },
        Endpoint::OpenAiModels => openai_models(),
        Endpoint::AnthropicModels => match anthropic_models(state, uri.query()) {
            Ok(r) => r,
            Err(reason) => state.reject(reason),
        },
    }
}

/// 收到的凭据（OpenAI：`Authorization: Bearer` 之后的部分；Anthropic：`x-api-key`）。
fn presented_key(headers: &HeaderMap, anthropic: bool) -> String {
    let value = |name: &str| {
        headers
            .get(name)
            .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
            .unwrap_or_default()
    };
    if anthropic {
        value("x-api-key")
    } else {
        let auth = value("authorization");
        auth.strip_prefix("Bearer ").unwrap_or(&auth).to_string()
    }
}

fn unauthorized(presented: &str) -> Response {
    error(
        401,
        "authentication_error",
        &format!("Incorrect API key provided: {presented}"),
        &[],
    )
}

fn header_shape(headers: &HeaderMap, anthropic: bool, post: bool) -> Result<(), String> {
    if post {
        let ct = headers
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("");
        if !ct.starts_with("application/json") {
            return Err(format!("content-type must be application/json, got {ct:?}"));
        }
    }
    if anthropic {
        let version = headers
            .get("anthropic-version")
            .and_then(|v| v.to_str().ok());
        if version != Some(ANTHROPIC_VERSION) {
            return Err(format!(
                "anthropic-version must be {ANTHROPIC_VERSION}, got {version:?}"
            ));
        }
        if headers.contains_key("authorization") {
            return Err("anthropic requests authenticate with x-api-key, not Authorization".into());
        }
    } else if headers.contains_key("x-api-key") || headers.contains_key("anthropic-version") {
        return Err("openai requests must not carry x-api-key or anthropic-version".into());
    }
    Ok(())
}

/// 校验后的对话请求。
struct ChatInput {
    model: String,
    /// 所有消息的文字（按顺序）
    texts: Vec<String>,
    /// 第一张图片左上角的颜色
    first_pixel: Option<[u8; 3]>,
    /// 有 assistant 消息（修复的一轮）
    repairing: bool,
    /// 请求了结构化输出
    structured: bool,
}

fn parse_body(body: &[u8]) -> Result<Map<String, Value>, String> {
    match serde_json::from_slice::<Value>(body) {
        Ok(Value::Object(o)) => Ok(o),
        Ok(_) => Err("the body is not a JSON object".into()),
        Err(e) => Err(format!("the body is not JSON: {e}")),
    }
}

fn forbid(obj: &Map<String, Value>, keys: &[&str]) -> Result<(), String> {
    match keys.iter().find(|k| obj.contains_key(**k)) {
        Some(k) => Err(format!("unexpected field {k}")),
        None => Ok(()),
    }
}

/// model、max_tokens 与 stream。
fn common_fields(obj: &Map<String, Value>) -> Result<String, String> {
    if obj.get("stream").is_some_and(|s| *s != Value::Bool(false)) {
        return Err("stream must be false or absent".into());
    }
    obj.get("max_tokens")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)
        .ok_or("max_tokens must be a positive integer")?;
    obj.get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.is_empty())
        .map(str::to_string)
        .ok_or_else(|| "missing model".to_string())
}

fn is_schema_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
}

fn only_keys(obj: &Map<String, Value>, allowed: &[&str], what: &str) -> Result<(), String> {
    match obj.keys().find(|k| !allowed.contains(&k.as_str())) {
        Some(k) => Err(format!("unexpected field {k} in {what}")),
        None => Ok(()),
    }
}

fn validate_openai(body: &[u8]) -> Result<ChatInput, String> {
    let obj = parse_body(body)?;
    forbid(
        &obj,
        &[
            "temperature",
            "top_p",
            "top_k",
            "seed",
            "max_completion_tokens",
            "json_schema",
            "output_config",
        ],
    )?;
    let model = common_fields(&obj)?;
    let messages = obj
        .get("messages")
        .and_then(Value::as_array)
        .filter(|m| !m.is_empty())
        .ok_or("messages must be a non-empty array")?;
    let mut input = ChatInput {
        model,
        texts: Vec::new(),
        first_pixel: None,
        repairing: false,
        structured: false,
    };
    let mut last_role = "";
    for (i, m) in messages.iter().enumerate() {
        let role = m
            .get("role")
            .and_then(Value::as_str)
            .filter(|r| matches!(*r, "system" | "user" | "assistant"))
            .ok_or_else(|| format!("messages[{i}].role must be system, user or assistant"))?;
        last_role = role;
        input.repairing |= role == "assistant";
        match m.get("content") {
            Some(Value::String(s)) => input.texts.push(s.clone()),
            Some(Value::Array(parts)) => {
                for (j, p) in parts.iter().enumerate() {
                    match p.get("type").and_then(Value::as_str) {
                        Some("text") => input.texts.push(
                            p.get("text")
                                .and_then(Value::as_str)
                                .ok_or_else(|| format!("messages[{i}].content[{j}].text"))?
                                .to_string(),
                        ),
                        Some("image_url") => {
                            if role != "user" {
                                return Err(format!("messages[{i}]: images only in user messages"));
                            }
                            let iu = p
                                .get("image_url")
                                .and_then(Value::as_object)
                                .ok_or_else(|| format!("messages[{i}].content[{j}].image_url"))?;
                            only_keys(iu, &["url"], "image_url")?;
                            let data = iu
                                .get("url")
                                .and_then(Value::as_str)
                                .and_then(|u| u.strip_prefix("data:image/jpeg;base64,"))
                                .ok_or("image_url.url must be a data:image/jpeg;base64 URL")?;
                            let (px, _) = jpeg_top_left(data)?;
                            input.first_pixel.get_or_insert(px);
                        }
                        other => {
                            return Err(format!(
                                "messages[{i}].content[{j}]: unsupported part type {other:?}"
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(format!(
                    "messages[{i}].content must be a string or an array"
                ));
            }
        }
    }
    if last_role != "user" {
        return Err("the last message must be from the user".into());
    }
    if let Some(rf) = obj.get("response_format") {
        let rf = rf.as_object().ok_or("response_format must be an object")?;
        match rf.get("type").and_then(Value::as_str) {
            Some("json_object") => only_keys(rf, &["type"], "response_format")?,
            Some("json_schema") => {
                only_keys(rf, &["type", "json_schema"], "response_format")?;
                let js = rf
                    .get("json_schema")
                    .and_then(Value::as_object)
                    .ok_or("response_format.json_schema must be an object")?;
                only_keys(
                    js,
                    &["name", "strict", "schema", "description"],
                    "json_schema",
                )?;
                if !js
                    .get("name")
                    .and_then(Value::as_str)
                    .is_some_and(is_schema_name)
                {
                    return Err("json_schema.name must match ^[A-Za-z0-9_-]{1,64}$".into());
                }
                if js.get("strict") != Some(&Value::Bool(true)) {
                    return Err("json_schema.strict must be true".into());
                }
                if !js.get("schema").is_some_and(Value::is_object) {
                    return Err("json_schema.schema must be an object".into());
                }
            }
            other => return Err(format!("unsupported response_format type {other:?}")),
        }
        input.structured = true;
    }
    Ok(input)
}

fn validate_anthropic(body: &[u8]) -> Result<ChatInput, String> {
    let obj = parse_body(body)?;
    forbid(
        &obj,
        &[
            "temperature",
            "top_p",
            "top_k",
            "response_format",
            "output_format",
        ],
    )?;
    let model = common_fields(&obj)?;
    let mut input = ChatInput {
        model,
        texts: Vec::new(),
        first_pixel: None,
        repairing: false,
        structured: false,
    };
    match obj.get("system") {
        None => {}
        Some(Value::String(s)) => input.texts.push(s.clone()),
        Some(Value::Array(blocks)) => {
            for b in blocks {
                let text = b
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|_| b.get("type").and_then(Value::as_str) == Some("text"))
                    .ok_or("system blocks must be text blocks")?;
                input.texts.push(text.to_string());
            }
        }
        Some(_) => return Err("system must be a string or an array of text blocks".into()),
    }
    let messages = obj
        .get("messages")
        .and_then(Value::as_array)
        .filter(|m| !m.is_empty())
        .ok_or("messages must be a non-empty array")?;
    let mut last_role = "";
    for (i, m) in messages.iter().enumerate() {
        let role = m
            .get("role")
            .and_then(Value::as_str)
            .filter(|r| matches!(*r, "user" | "assistant"))
            .ok_or_else(|| format!("messages[{i}].role must be user or assistant"))?;
        last_role = role;
        input.repairing |= role == "assistant";
        match m.get("content") {
            Some(Value::String(s)) if !s.is_empty() => input.texts.push(s.clone()),
            Some(Value::Array(blocks)) if !blocks.is_empty() => {
                let mut seen_text = false;
                for (j, b) in blocks.iter().enumerate() {
                    match b.get("type").and_then(Value::as_str) {
                        Some("text") => {
                            let text = b
                                .get("text")
                                .and_then(Value::as_str)
                                .filter(|t| !t.trim().is_empty())
                                .ok_or_else(|| {
                                    format!(
                                        "messages[{i}].content[{j}]: text blocks must contain non-whitespace text"
                                    )
                                })?;
                            input.texts.push(text.to_string());
                            seen_text = true;
                        }
                        Some("image") => {
                            if role != "user" {
                                return Err(format!("messages[{i}]: images only in user messages"));
                            }
                            if seen_text {
                                return Err(format!(
                                    "messages[{i}]: image blocks must come before text blocks"
                                ));
                            }
                            let block = b.as_object().ok_or("image block")?;
                            only_keys(block, &["type", "source"], "image block")?;
                            let source = b
                                .get("source")
                                .and_then(Value::as_object)
                                .ok_or("image.source must be an object")?;
                            only_keys(source, &["type", "media_type", "data"], "image.source")?;
                            if source.get("type").and_then(Value::as_str) != Some("base64")
                                || source.get("media_type").and_then(Value::as_str)
                                    != Some("image/jpeg")
                            {
                                return Err(
                                    "image.source must be {type: base64, media_type: image/jpeg}"
                                        .into(),
                                );
                            }
                            let data = source
                                .get("data")
                                .and_then(Value::as_str)
                                .ok_or("image.source.data must be a string")?;
                            let (px, _) = jpeg_top_left(data)?;
                            input.first_pixel.get_or_insert(px);
                        }
                        other => {
                            return Err(format!(
                                "messages[{i}].content[{j}]: unsupported block type {other:?}"
                            ));
                        }
                    }
                }
            }
            _ => {
                return Err(format!(
                    "messages[{i}].content must be a non-empty string or array"
                ));
            }
        }
    }
    if last_role != "user" {
        return Err("the last message must be from the user (no assistant prefill)".into());
    }
    if let Some(oc) = obj.get("output_config") {
        let oc = oc.as_object().ok_or("output_config must be an object")?;
        only_keys(oc, &["format"], "output_config")?;
        let format = oc
            .get("format")
            .and_then(Value::as_object)
            .ok_or("output_config.format must be an object")?;
        only_keys(format, &["type", "schema"], "output_config.format")?;
        if format.get("type").and_then(Value::as_str) != Some("json_schema")
            || !format.get("schema").is_some_and(Value::is_object)
        {
            return Err("output_config.format must be {type: json_schema, schema: {…}}".into());
        }
        input.structured = true;
    }
    Ok(input)
}

/// 提供方级的行为：返回 Some 时直接用这个响应。
async fn behave(state: &LlmState, input: &ChatInput, presented: &str) -> Option<Response> {
    match LlmBehavior::from_model(&input.model) {
        LlmBehavior::Slow => {
            tokio::time::sleep(Duration::from_millis(500)).await;
            None
        }
        LlmBehavior::Hang => {
            tokio::time::sleep(Duration::from_secs(600)).await;
            Some(error(504, "timeout_error", "the mock stopped hanging", &[]))
        }
        LlmBehavior::RateLimitedOnce => {
            let first = lock(&state.limited_once).insert(input.model.clone());
            first.then(|| {
                error(
                    429,
                    "rate_limit_error",
                    "rate limited (once)",
                    &[("retry-after", "3".into())],
                )
            })
        }
        LlmBehavior::RateLimited => Some(error(
            429,
            "rate_limit_error",
            "rate limited",
            &[("retry-after", "120".into())],
        )),
        LlmBehavior::ServerError => Some(error(500, "api_error", "internal server error", &[])),
        LlmBehavior::Overloaded => Some(error(529, "overloaded_error", "Overloaded", &[])),
        LlmBehavior::Unauthorized => Some(unauthorized(presented)),
        LlmBehavior::NoJsonMode if input.structured => Some(error(
            400,
            "invalid_request_error",
            "this model does not support structured output",
            &[],
        )),
        _ => None,
    }
}

/// 前一半（按字符）。
fn half(text: &str) -> String {
    let n = text.chars().count() / 2;
    text.chars().take(n).collect()
}

/// 把占位字符换成不是 UTF-8 的字节。
fn with_invalid_utf8(body: Vec<u8>) -> Vec<u8> {
    let mut mark = [0u8; 4];
    let mark = NON_UTF8_MARK.encode_utf8(&mut mark).as_bytes().to_vec();
    let mut out = Vec::with_capacity(body.len());
    let mut i = 0;
    while i < body.len() {
        if body[i..].starts_with(&mark) {
            out.extend_from_slice(&[0xff, 0xfe]);
            i += mark.len();
        } else {
            out.push(body[i]);
            i += 1;
        }
    }
    out
}

async fn chat(
    state: &LlmState,
    input: ChatInput,
    presented: &str,
    request_len: usize,
    anthropic: bool,
) -> Response {
    if let Some(r) = behave(state, &input, presented).await {
        return r;
    }
    let behavior = LlmBehavior::from_model(&input.model);
    let scenario = input
        .first_pixel
        .map_or(LlmScenario::Default, LlmScenario::from_color);
    let content = llm_content(scenario, &input.texts, input.repairing);
    let id = state.next_id.fetch_add(1, Ordering::SeqCst);
    let input_tokens = (request_len / 4) as u64;
    let body = if anthropic {
        anthropic_reply(id, &input.model, behavior, &content, input_tokens)
    } else {
        openai_reply(id, &input.model, behavior, &content, input_tokens)
    };
    let bytes = serde_json::to_vec(&body).unwrap_or_default();
    respond(200, &[], with_invalid_utf8(bytes))
}

fn openai_reply(
    id: u64,
    model: &str,
    behavior: LlmBehavior,
    content: &str,
    input_tokens: u64,
) -> Value {
    let (content, refusal, finish) = match behavior {
        LlmBehavior::Refuse => (
            Value::Null,
            json!("I can't help with that request."),
            "stop",
        ),
        LlmBehavior::ContentFilter => (json!(""), Value::Null, "content_filter"),
        LlmBehavior::Truncate => (json!(half(content)), Value::Null, "length"),
        _ => (json!(content), Value::Null, "stop"),
    };
    let output_tokens = content.as_str().map_or(0, |c| c.len() as u64 / 4 + 1);
    let mut message = json!({"role": "assistant", "content": content, "refusal": refusal});
    if behavior == LlmBehavior::Reasoning {
        message["reasoning_content"] = json!(MOCK_REASONING[0]);
        message["reasoning"] = json!("(the reasoning field; reasoning_content takes precedence)");
    }
    json!({
        "id": format!("chatcmpl-mock-{id}"),
        "object": "chat.completion",
        "created": 0,
        "model": model,
        "choices": [{
            "index": 0,
            "message": message,
            "finish_reason": finish,
        }],
        "usage": {
            "prompt_tokens": input_tokens,
            "completion_tokens": output_tokens,
            "total_tokens": input_tokens + output_tokens,
        },
    })
}

/// `mock/reasoning` 的思考链：OpenAI 的 `reasoning_content` 为第一段；Anthropic 为两个 thinking 块。
pub const MOCK_REASONING: [&str; 2] = [
    "The user wants a description. The image is a solid color.",
    "Check the references before writing the JSON.",
];

/// `mock/reasoning` 的 Anthropic 回复：两个 thinking 块与一个 redacted_thinking 块，之后是正常的块。
fn reasoning_blocks(text: &str) -> Vec<Value> {
    let mut out = vec![
        json!({"type": "thinking", "thinking": MOCK_REASONING[0], "signature": "mock-signature-1"}),
        json!({"type": "redacted_thinking", "data": "bW9jay1yZWRhY3RlZA=="}),
        json!({"type": "thinking", "thinking": MOCK_REASONING[1], "signature": "mock-signature-2"}),
    ];
    out.extend(blocks(text).into_iter().skip(1));
    out
}

/// thinking 块与分成两半的 text 块。
fn blocks(text: &str) -> Vec<Value> {
    let mut out = vec![json!({
        "type": "thinking",
        "thinking": "Looking at the image and the references.",
        "signature": "mock-signature",
    })];
    let first = half(text);
    let rest: String = text.chars().skip(first.chars().count()).collect();
    for part in [first, rest] {
        if !part.is_empty() {
            out.push(json!({"type": "text", "text": part}));
        }
    }
    out
}

fn anthropic_reply(
    id: u64,
    model: &str,
    behavior: LlmBehavior,
    content: &str,
    input_tokens: u64,
) -> Value {
    let (content, stop_reason, stop_details) = match behavior {
        LlmBehavior::Refuse | LlmBehavior::ContentFilter => (
            Vec::new(),
            "refusal",
            json!({"type": "refusal", "category": null, "explanation": "The request was declined."}),
        ),
        LlmBehavior::Truncate => (blocks(&half(content)), "max_tokens", Value::Null),
        LlmBehavior::Reasoning => (reasoning_blocks(content), "end_turn", Value::Null),
        _ => (blocks(content), "end_turn", Value::Null),
    };
    let output_tokens = content
        .iter()
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .map(|t| t.len() as u64 / 4)
        .sum::<u64>()
        + 1;
    json!({
        "id": format!("msg_mock_{id}"),
        "type": "message",
        "role": "assistant",
        "model": model,
        "content": content,
        "stop_reason": stop_reason,
        "stop_sequence": null,
        "stop_details": stop_details,
        "usage": {"input_tokens": input_tokens, "output_tokens": output_tokens},
    })
}

/// OpenAI 的模型列表：不排序，并有一项重复（客户端排序、去重）。
fn openai_models() -> Response {
    let mut ids = all_models();
    ids.reverse();
    if let Some(first) = ids.first().cloned() {
        ids.push(first);
    }
    let data: Vec<Value> = ids
        .iter()
        .map(|id| json!({"id": id, "object": "model", "created": 0, "owned_by": "descrit-mock"}))
        .collect();
    respond(
        200,
        &[],
        json!({"object": "list", "data": data}).to_string(),
    )
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        let hex = |b: u8| char::from(b).to_digit(16);
        match (bytes[i], bytes.get(i + 1), bytes.get(i + 2)) {
            (b'%', Some(&h), Some(&l)) if hex(h).is_some() && hex(l).is_some() => {
                out.push((hex(h).unwrap_or(0) * 16 + hex(l).unwrap_or(0)) as u8);
                i += 3;
            }
            (b'+', _, _) => {
                out.push(b' ');
                i += 1;
            }
            (b, _, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Anthropic 的模型列表：新的在前（这里按 id 降序），按 `limit` 与 `after_id` 分页。
fn anthropic_models(state: &LlmState, query: Option<&str>) -> Result<Response, String> {
    let mut limit = 20usize;
    let mut after_id = None;
    for pair in query.unwrap_or("").split('&').filter(|p| !p.is_empty()) {
        let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
        match k {
            "limit" => {
                limit = v
                    .parse::<usize>()
                    .ok()
                    .filter(|n| (1..=1000).contains(n))
                    .ok_or("limit must be an integer in 1..=1000")?;
            }
            "after_id" => after_id = Some(percent_decode(v)),
            "before_id" => return Err("before_id is not supported by the mock".into()),
            _ => {}
        }
    }
    let mut ids = MockLlm::model_ids();
    ids.reverse();
    let start = match &after_id {
        Some(a) => ids.iter().position(|x| x == a).map_or(ids.len(), |p| p + 1),
        None => 0,
    };
    let size = limit.min(state.options.page_size.max(1));
    let end = (start + size).min(ids.len());
    let page = &ids[start..end];
    let data: Vec<Value> = page
        .iter()
        .map(|id| {
            json!({"type": "model", "id": id, "display_name": id, "created_at": "2026-01-01T00:00:00Z"})
        })
        .collect();
    Ok(respond(
        200,
        &[],
        json!({
            "data": data,
            "has_more": end < ids.len(),
            "first_id": page.first(),
            "last_id": page.last(),
        })
        .to_string(),
    ))
}
