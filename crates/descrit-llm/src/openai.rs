//! OpenAI 兼容的 Chat Completions：`POST {base}/chat/completions`、`GET {base}/models`。
//!
//! 按 OpenAI 官方 API 参考（Chat Completions 与 Models，2026-12-02 核对）：
//! - 鉴权 `Authorization: Bearer <secret>`；没有凭据时不发送；
//! - 图像为 `{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,…"}}`，不发送 `detail`（服务端按 auto）；
//!   只在 user 消息中；
//! - `json_schema` → `response_format: {type: "json_schema", json_schema: {name, strict: true, schema}}`，
//!   `json_object` → `response_format: {type: "json_object"}`，`none` 不发送；
//! - 长度用 `max_tokens`，`stream: false`。官方文档已把 `max_tokens` 标为弃用（改用 `max_completion_tokens`，
//!   o 系列模型不接受 `max_tokens`），但本地的兼容服务普遍只认 `max_tokens`；
//! - 不发送 temperature、top_p、seed 等采样参数；
//! - 回复取 `choices[0].message.content`（个别兼容服务给出部件数组时，按顺序拼接其中的 `text`）；
//!   `message.refusal` 非空或 `finish_reason = content_filter` 为拒绝回答，`finish_reason = length` 为截断；
//!   用量为 `usage.prompt_tokens`、`usage.completion_tokens`；调用记录另取思考链：`message.reasoning_content`
//!   或 `message.reasoning`（OpenAI 兼容的本地服务常用，前者优先；空字符串按没有，两者都空时为 null）；
//! - 模型列表为 `{object: "list", data: [{id, object, created, owned_by}]}`，没有分页参数；
//! - 可重试的状态：408、429、500、502、503、504。

use descrit_app::{
    CallLog, ChatRequest, Finish, LlmEndpoint, ModelListing, Part, RemoteError, Role, SentImage,
    Usage,
};
use descrit_domain::{CallExtraction, JsonMode};
use descrit_net::{HeaderValue, Policy, Request, header};
use serde_json::{Value, json};

use crate::image::encode_jpeg;
use crate::llm::{Parsed, Prepared, bad_shape, extraction_usage, local_rejection, verdict_of};
use crate::record::{JsonBody, Scrub, extraction, sent_image};
use crate::transport::{join, json_headers, secret_header};

pub(crate) const RETRYABLE: &[u16] = &[408, 429, 500, 502, 503, 504];

fn auth_headers(request: &mut Request, ep: &LlmEndpoint) -> Result<(), RemoteError> {
    if let Some(secret) = &ep.secret {
        request.headers.insert(
            header::AUTHORIZATION,
            secret_header(format!("Bearer {}", secret.expose()))?,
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
    let mut messages = Vec::with_capacity(req.messages.len());
    for m in &req.messages {
        let role = match m.role {
            Role::System => "system",
            Role::User => "user",
            Role::Assistant => "assistant",
        };
        let content = match m.parts.as_slice() {
            [Part::Text(text)] => json!(text),
            parts => {
                let mut out = Vec::with_capacity(parts.len());
                for p in parts {
                    match p {
                        Part::Text(text) => out.push(json!({"type": "text", "text": text})),
                        Part::Image { image, max_edge } => {
                            if m.role != Role::User {
                                return Err(local_rejection(
                                    "images can only be sent in user messages",
                                ));
                            }
                            let encoded = encode_jpeg(image, *max_edge)?;
                            image_at.push((
                                format!(
                                    "/messages/{}/content/{}/image_url/url",
                                    messages.len(),
                                    out.len()
                                ),
                                sent_image(&encoded, *max_edge),
                            ));
                            out.push(json!({
                                "type": "image_url",
                                "image_url": {"url": format!("data:image/jpeg;base64,{}", encoded.base64())},
                            }));
                            sent_images.push(encoded.sent);
                        }
                    }
                }
                Value::Array(out)
            }
        };
        messages.push(json!({"role": role, "content": content}));
    }
    let mut body = json!({
        "model": req.model,
        "messages": messages,
        "max_tokens": req.max_output_tokens,
        "stream": false,
    });
    match (req.json_mode, &req.schema) {
        (JsonMode::JsonSchema, Some(schema)) => {
            body["response_format"] = json!({
                "type": "json_schema",
                "json_schema": {"name": schema.name, "strict": true, "schema": schema.schema},
            });
        }
        // 没有给出 schema 时退回到只要求 JSON 对象
        (JsonMode::JsonSchema, None) | (JsonMode::JsonObject, _) => {
            body["response_format"] = json!({"type": "json_object"});
        }
        (JsonMode::None, _) => {}
    }
    let mut body = JsonBody {
        value: body,
        images: image_at,
    }
    .finish(log, ep.secret.as_ref())?;
    let sent = std::mem::take(&mut body.sent);
    let mut request = Request::post(join(&ep.base_url, "/chat/completions"), policy, sent);
    json_headers(&mut request.headers);
    auth_headers(&mut request, ep)?;
    Ok(Prepared {
        request,
        body,
        sent_images,
    })
}

/// 调用记录中提取的部分（回复的形状已由 [`parse_chat`] 确认）。思考链取非空的 `reasoning_content`，否则取非空的
/// `reasoning`，都没有时为 None。
pub(crate) fn extract(v: &Value, parsed: &Parsed, scrub: &Scrub) -> CallExtraction {
    let choice = v.get("choices").and_then(|c| c.get(0));
    let message = choice.and_then(|c| c.get("message"));
    let content = match message.and_then(|m| m.get("content")) {
        Some(Value::String(s)) => Some(s.as_str()),
        Some(Value::Array(_)) => Some(parsed.content.as_str()),
        _ => None,
    };
    let reasoning = message.and_then(|m| {
        ["reasoning_content", "reasoning"]
            .iter()
            .find_map(|k| m.get(*k).and_then(Value::as_str).filter(|s| !s.is_empty()))
    });
    let finish = choice
        .and_then(|c| c.get("finish_reason"))
        .and_then(Value::as_str)
        .map(str::to_string);
    extraction(
        scrub,
        content,
        reasoning,
        finish,
        extraction_usage(v.get("usage"), "prompt_tokens", "completion_tokens"),
        verdict_of(parsed.finish),
    )
}

pub(crate) fn parse_chat(v: &Value) -> Result<Parsed, RemoteError> {
    let choice = v
        .get("choices")
        .and_then(|c| c.get(0))
        .ok_or_else(|| bad_shape("openai chat", "no choices[0]"))?;
    let message = choice
        .get("message")
        .filter(|m| m.is_object())
        .ok_or_else(|| bad_shape("openai chat", "no choices[0].message"))?;
    let content = match message.get("content") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Array(parts)) => parts
            .iter()
            .filter_map(|p| p.get("text").and_then(Value::as_str))
            .collect(),
        Some(_) => {
            return Err(bad_shape(
                "openai chat",
                "choices[0].message.content is not a string",
            ));
        }
    };
    let refused = message
        .get("refusal")
        .and_then(Value::as_str)
        .is_some_and(|s| !s.trim().is_empty());
    let finish_reason = choice.get("finish_reason").and_then(Value::as_str);
    let finish = if refused || finish_reason == Some("content_filter") {
        Finish::Refused
    } else if finish_reason == Some("length") {
        Finish::Truncated
    } else {
        Finish::Stop
    };
    let usage = v.get("usage").filter(|u| u.is_object()).map(|u| Usage {
        input_tokens: u.get("prompt_tokens").and_then(Value::as_u64),
        output_tokens: u.get("completion_tokens").and_then(Value::as_u64),
    });
    Ok(Parsed {
        content,
        finish,
        usage,
    })
}

pub(crate) fn models_request(ep: &LlmEndpoint, policy: Policy) -> Result<Request, RemoteError> {
    let mut request = Request::get(join(&ep.base_url, "/models"), policy);
    request
        .headers
        .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
    auth_headers(&mut request, ep)?;
    Ok(request)
}

pub(crate) fn parse_models(v: &Value) -> Result<Vec<ModelListing>, RemoteError> {
    let data = v
        .get("data")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_shape("openai models", "no data array"))?;
    Ok(data
        .iter()
        .filter_map(|m| {
            let id = m.get("id").and_then(Value::as_str)?;
            Some(ModelListing {
                id: id.to_string(),
                owned_by: m
                    .get("owned_by")
                    .and_then(Value::as_str)
                    .map(str::to_string),
            })
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 思考链：非空的 `reasoning_content` 优先；空字符串按没有，退回到 `reasoning`；都空时为 None。
    #[test]
    fn empty_reasoning_falls_back() {
        let reasoning = |message: Value| {
            let v = json!({"choices": [{"message": message, "finish_reason": "stop"}]});
            let parsed = parse_chat(&v).unwrap();
            extract(&v, &parsed, &Scrub::default()).reasoning
        };
        let m =
            |rc: Value, r: Value| json!({"content": "x", "reasoning_content": rc, "reasoning": r});
        assert_eq!(reasoning(m(json!("a"), json!("b"))).as_deref(), Some("a"));
        assert_eq!(reasoning(m(json!(""), json!("b"))).as_deref(), Some("b"));
        assert_eq!(reasoning(m(json!(null), json!("b"))).as_deref(), Some("b"));
        assert_eq!(reasoning(m(json!(""), json!(""))), None);
        assert_eq!(reasoning(json!({"content": "x"})), None);
    }

    #[test]
    fn replies_are_classified() {
        let p = parse_chat(&json!({
            "choices": [{"message": {"role": "assistant", "content": "{\"a\":1}"}, "finish_reason": "stop"}],
            "usage": {"prompt_tokens": 12, "completion_tokens": 3, "total_tokens": 15}
        }))
        .unwrap();
        assert_eq!(p.content, "{\"a\":1}");
        assert_eq!(p.finish, Finish::Stop);
        assert_eq!(
            p.usage,
            Some(Usage {
                input_tokens: Some(12),
                output_tokens: Some(3)
            })
        );
        let p = parse_chat(&json!({
            "choices": [{"message": {"content": null, "refusal": "I can't help with that."}, "finish_reason": "stop"}]
        }))
        .unwrap();
        assert_eq!((p.content.as_str(), p.finish), ("", Finish::Refused));
        assert_eq!(p.usage, None);
        let p = parse_chat(&json!({
            "choices": [{"message": {"content": ""}, "finish_reason": "content_filter"}]
        }))
        .unwrap();
        assert_eq!(p.finish, Finish::Refused);
        let p = parse_chat(&json!({
            "choices": [{"message": {"content": "{\"a\":", "refusal": null}, "finish_reason": "length"}]
        }))
        .unwrap();
        assert_eq!(p.finish, Finish::Truncated);
        let p = parse_chat(&json!({
            "choices": [{"message": {"content": [{"type": "text", "text": "ab"}, {"type": "text", "text": "c"}]}}]
        }))
        .unwrap();
        assert_eq!((p.content.as_str(), p.finish), ("abc", Finish::Stop));
        assert!(matches!(
            parse_chat(&json!({"choices": []})),
            Err(RemoteError::BadResponse(_))
        ));
        assert!(matches!(
            parse_chat(&json!({"choices": [{"message": {"content": 5}}]})),
            Err(RemoteError::BadResponse(_))
        ));
    }

    #[test]
    fn models_skip_entries_without_an_id() {
        let m = parse_models(&json!({"object": "list", "data": [
            {"id": "b", "object": "model", "owned_by": "x"},
            {"object": "model"},
            {"id": "a"}
        ]}))
        .unwrap();
        assert_eq!(
            m,
            vec![
                ModelListing {
                    id: "b".into(),
                    owned_by: Some("x".into())
                },
                ModelListing {
                    id: "a".into(),
                    owned_by: None
                },
            ]
        );
        assert!(parse_models(&json!({"models": []})).is_err());
    }
}
