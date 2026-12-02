//! Anthropic Messages API：`POST {base}/v1/messages`、`GET {base}/v1/models`（base 不含 `/v1`）。
//!
//! 按 Anthropic 官方文档（经 claude-api 技能与 platform.claude.com 的 API 参考，2026-12-02 核对）：
//! - 请求头 `x-api-key: <secret>`（没有凭据时不发送）、`anthropic-version: 2026-10-21`（[`ANTHROPIC_VERSION`]）、
//!   `content-type: application/json`；
//! - system 消息的文字合并为顶层的 `system`；其余消息的内容为块数组，图像块
//!   `{"type":"image","source":{"type":"base64","media_type":"image/jpeg","data":"…"}}` 排在同一消息的文字块之前，
//!   只在 user 消息中；空的文字块不发送（API 不接受）；
//! - `json_schema` → `output_config: {format: {type: "json_schema", schema}}`（不是旧的 `output_format`，
//!   不需要 beta 头）；`none` 只靠提示词；本协议没有 `json_object`（保存配置时已拒绝，这里按 `none` 处理）；
//! - `max_tokens` 必填；不发送 temperature、top_p、top_k：自 `2026-10-21` 起任何模型收到它们都返回 400；
//!   也不做 assistant 预填（新模型返回 400），最后一条消息总是 user；
//! - 回复按顺序拼接 `content` 中所有 `text` 块（忽略 thinking、redacted_thinking 等块；调用记录另取 thinking
//!   块的 `thinking`，以空行连接，作为思考链）；
//!   `stop_reason = refusal` 为拒绝回答（HTTP 200，可能带 `stop_details`），`max_tokens` 与
//!   `model_context_window_exceeded` 为截断；用量为 `usage.input_tokens`、`usage.output_tokens`；
//! - 模型列表分页：`limit`（1–1000，默认 20）与 `after_id`，响应为 `{data, has_more, first_id, last_id}`；
//! - 可重试的状态：408、429、500、502、503、504、529（overloaded），并遵从响应头 `x-should-retry`。

use descrit_app::{
    CallLog, ChatRequest, Finish, LlmEndpoint, ModelListing, Part, RemoteError, Role, SentImage,
    Usage,
};
use descrit_domain::{CallExtraction, JsonMode};
use descrit_net::{HeaderName, HeaderValue, Policy, Request, header};
use serde_json::{Value, json};

use crate::image::encode_jpeg;
use crate::llm::{Parsed, Prepared, bad_shape, extraction_usage, local_rejection, verdict_of};
use crate::record::{JsonBody, Scrub, extraction, sent_image};
use crate::transport::{join, json_headers, secret_header};

/// 请求头 `anthropic-version` 的值（API 版本）。
pub const ANTHROPIC_VERSION: &str = "2026-10-21";

pub(crate) const RETRYABLE: &[u16] = &[408, 429, 500, 502, 503, 504, 529];

/// 列出模型时每页请求的数量（API 的上限）。
pub(crate) const MODELS_PAGE_LIMIT: u32 = 1000;

fn headers(request: &mut Request, ep: &LlmEndpoint) -> Result<(), RemoteError> {
    request.headers.insert(
        HeaderName::from_static("anthropic-version"),
        HeaderValue::from_static(ANTHROPIC_VERSION),
    );
    if let Some(secret) = &ep.secret {
        request.headers.insert(
            HeaderName::from_static("x-api-key"),
            secret_header(secret.expose().to_string())?,
        );
    }
    Ok(())
}

pub(crate) fn chat_request(
    ep: &LlmEndpoint,
    req: &ChatRequest,
    policy: Policy,
    log: &CallLog,
) -> Result<Prepared, RemoteError> {
    let mut sent_images: Vec<SentImage> = Vec::new();
    let mut image_at = Vec::new();
    let mut system: Vec<&str> = Vec::new();
    let mut messages = Vec::with_capacity(req.messages.len());
    for m in &req.messages {
        let role = match m.role {
            Role::System => {
                for p in &m.parts {
                    match p {
                        Part::Text(text) if !text.is_empty() => system.push(text),
                        Part::Text(_) => {}
                        Part::Image { .. } => {
                            return Err(local_rejection(
                                "images can only be sent in user messages",
                            ));
                        }
                    }
                }
                continue;
            }
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let mut images = Vec::new();
        let mut recorded = Vec::new();
        let mut texts = Vec::new();
        for p in &m.parts {
            match p {
                Part::Text(text) if !text.trim().is_empty() => {
                    texts.push(json!({"type": "text", "text": text}));
                }
                Part::Text(_) => {}
                Part::Image { image, max_edge } => {
                    if m.role != Role::User {
                        return Err(local_rejection("images can only be sent in user messages"));
                    }
                    let encoded = encode_jpeg(image, *max_edge)?;
                    recorded.push((images.len(), sent_image(&encoded, *max_edge)));
                    images.push(json!({
                        "type": "image",
                        "source": {"type": "base64", "media_type": "image/jpeg", "data": encoded.base64()},
                    }));
                    sent_images.push(encoded.sent);
                }
            }
        }
        images.extend(texts);
        // 内容为空的消息（例如空的 assistant 回复）不发送：API 拒绝它；相邻的同角色消息由 API 合并
        if images.is_empty() {
            continue;
        }
        for (block, image) in recorded {
            image_at.push((
                format!("/messages/{}/content/{block}/source/data", messages.len()),
                image,
            ));
        }
        messages.push(json!({"role": role, "content": images}));
    }
    let mut body = json!({
        "model": req.model,
        "max_tokens": req.max_output_tokens,
        "messages": messages,
    });
    if !system.is_empty() {
        body["system"] = json!(system.join("\n\n"));
    }
    if let (JsonMode::JsonSchema, Some(schema)) = (req.json_mode, &req.schema) {
        body["output_config"] = json!({"format": {"type": "json_schema", "schema": schema.schema}});
    }
    let mut body = JsonBody {
        value: body,
        images: image_at,
    }
    .finish(log, ep.secret.as_ref())?;
    let sent = std::mem::take(&mut body.sent);
    let mut request = Request::post(join(&ep.base_url, "/v1/messages"), policy, sent);
    json_headers(&mut request.headers);
    headers(&mut request, ep)?;
    Ok(Prepared {
        request,
        body,
        sent_images,
    })
}

/// 调用记录中提取的部分（回复的形状已由 [`parse_chat`] 确认）：全部 text 块按顺序拼接为正文，全部 thinking
/// 块的 thinking 按顺序以空行连接为思考链（redacted_thinking 不可读，不取）。
pub(crate) fn extract(v: &Value, parsed: &Parsed, scrub: &Scrub) -> CallExtraction {
    let blocks = v.get("content").and_then(Value::as_array);
    let of_type = |kind: &str, field: &str| -> Vec<String> {
        blocks
            .into_iter()
            .flatten()
            .filter(|b| b.get("type").and_then(Value::as_str) == Some(kind))
            .filter_map(|b| b.get(field).and_then(Value::as_str))
            .map(str::to_string)
            .collect()
    };
    let texts = of_type("text", "text");
    let thinking = of_type("thinking", "thinking");
    let content = (!texts.is_empty()).then(|| texts.concat());
    let reasoning = (!thinking.is_empty()).then(|| thinking.join("\n\n"));
    extraction(
        scrub,
        content.as_deref(),
        reasoning.as_deref(),
        v.get("stop_reason")
            .and_then(Value::as_str)
            .map(str::to_string),
        extraction_usage(v.get("usage"), "input_tokens", "output_tokens"),
        verdict_of(parsed.finish),
    )
}

pub(crate) fn parse_chat(v: &Value) -> Result<Parsed, RemoteError> {
    if v.get("type").and_then(Value::as_str) == Some("error") {
        return Err(bad_shape("anthropic messages", "an error object"));
    }
    let blocks = v
        .get("content")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_shape("anthropic messages", "no content array"))?;
    let content: String = blocks
        .iter()
        .filter(|b| b.get("type").and_then(Value::as_str) == Some("text"))
        .filter_map(|b| b.get("text").and_then(Value::as_str))
        .collect();
    let finish = match v.get("stop_reason").and_then(Value::as_str) {
        Some("refusal") => Finish::Refused,
        Some("max_tokens" | "model_context_window_exceeded") => Finish::Truncated,
        _ => Finish::Stop,
    };
    let usage = v.get("usage").filter(|u| u.is_object()).map(|u| Usage {
        input_tokens: u.get("input_tokens").and_then(Value::as_u64),
        output_tokens: u.get("output_tokens").and_then(Value::as_u64),
    });
    Ok(Parsed {
        content,
        finish,
        usage,
    })
}

pub(crate) fn models_request(
    ep: &LlmEndpoint,
    policy: Policy,
    after_id: Option<&str>,
) -> Result<Request, RemoteError> {
    let mut url = format!(
        "{}?limit={MODELS_PAGE_LIMIT}",
        join(&ep.base_url, "/v1/models")
    );
    if let Some(after) = after_id {
        url.push_str("&after_id=");
        url.push_str(&percent_encode(after));
    }
    let mut request = Request::get(url, policy);
    request
        .headers
        .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    headers(&mut request, ep)?;
    Ok(request)
}

/// 一页模型：列表与下一页的游标（没有下一页时为 None）。
pub(crate) fn parse_models_page(
    v: &Value,
) -> Result<(Vec<ModelListing>, Option<String>), RemoteError> {
    let data = v
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_shape("anthropic models", "no data array"))?;
    let models: Vec<ModelListing> = data
        .iter()
        .filter_map(|m| m.get("id").and_then(Value::as_str))
        .map(|id| ModelListing {
            id: id.to_string(),
            owned_by: None,
        })
        .collect();
    let has_more = v.get("has_more").and_then(Value::as_bool) == Some(true);
    let next = if has_more && !data.is_empty() {
        v.get("last_id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .or_else(|| models.last().map(|m| m.id.clone()))
    } else {
        None
    };
    Ok((models, next))
}

/// 查询参数的百分号编码（只保留 RFC 3986 的非保留字符）。
fn percent_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_blocks_are_concatenated_and_thinking_is_ignored() {
        let p = parse_chat(&json!({
            "type": "message",
            "content": [
                {"type": "thinking", "thinking": "hmm", "signature": "s"},
                {"type": "text", "text": "{\"nl\":"},
                {"type": "redacted_thinking", "data": "x"},
                {"type": "text", "text": "\"a\"}"}
            ],
            "stop_reason": "end_turn",
            "usage": {"input_tokens": 100, "output_tokens": 7, "cache_read_input_tokens": 0}
        }))
        .unwrap();
        assert_eq!(p.content, "{\"nl\":\"a\"}");
        assert_eq!(p.finish, Finish::Stop);
        assert_eq!(
            p.usage,
            Some(Usage {
                input_tokens: Some(100),
                output_tokens: Some(7)
            })
        );
    }

    #[test]
    fn stop_reasons_are_classified() {
        let finish = |reason: &str| {
            parse_chat(&json!({"content": [], "stop_reason": reason}))
                .unwrap()
                .finish
        };
        assert_eq!(finish("refusal"), Finish::Refused);
        assert_eq!(finish("max_tokens"), Finish::Truncated);
        assert_eq!(finish("model_context_window_exceeded"), Finish::Truncated);
        assert_eq!(finish("end_turn"), Finish::Stop);
        assert_eq!(finish("pause_turn"), Finish::Stop);
        assert!(matches!(
            parse_chat(&json!({"type": "error", "error": {"type": "overloaded_error"}})),
            Err(RemoteError::BadResponse(_))
        ));
        assert!(parse_chat(&json!({"stop_reason": "end_turn"})).is_err());
    }

    #[test]
    fn model_pages_follow_last_id() {
        let (m, next) = parse_models_page(&json!({
            "data": [{"type": "model", "id": "b"}, {"type": "model", "id": "a"}],
            "has_more": true, "first_id": "b", "last_id": "a"
        }))
        .unwrap();
        assert_eq!(m.len(), 2);
        assert_eq!(next.as_deref(), Some("a"));
        let (_, next) = parse_models_page(&json!({
            "data": [{"id": "c"}], "has_more": false, "first_id": "c", "last_id": "c"
        }))
        .unwrap();
        assert_eq!(next, None);
        // has_more 但没有 last_id：用最后一项的 id
        let (_, next) =
            parse_models_page(&json!({"data": [{"id": "d"}], "has_more": true})).unwrap();
        assert_eq!(next.as_deref(), Some("d"));
        // 空页不再继续
        let (_, next) =
            parse_models_page(&json!({"data": [], "has_more": true, "last_id": "x"})).unwrap();
        assert_eq!(next, None);
        assert_eq!(percent_encode("a b/c-d_e.f~"), "a%20b%2Fc-d_e.f~");
    }
}
