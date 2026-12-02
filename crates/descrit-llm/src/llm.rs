//! [`LlmClient`] 的实现：按端点的协议分派到 [`crate::openai`] 或 [`crate::anthropic`]。
//!
//! 一次对话：先编码图像（不占提供方的许可），再取得许可，之后发出请求（含传输重试）；许可在整个调用期间
//! 持有，包括重试之前的等待（429 时也就不会让排队的请求立即补上）。

use std::sync::Arc;
use std::sync::atomic::Ordering;

use descrit_app::{
    Cancel, ChatReply, ChatRequest, Finish, LlmClient, LlmEndpoint, ModelListing, RemoteError,
    SentImage, Usage,
};
use descrit_domain::LlmProtocol;
use descrit_net::Request;
use serde_json::Value;

use crate::transport::{Call, Transport, endpoint_policy, parse_json_body, redact_error};
use crate::{anthropic, openai};

/// 列出模型时至多返回的数量。
pub const MAX_MODELS: usize = 2000;

/// 列出模型时至多读取的页数（防止上游的游标不前进）。
const MAX_MODEL_PAGES: usize = 100;

/// 编码好的请求。
pub(crate) struct Prepared {
    pub request: Request,
    pub sent_images: Vec<SentImage>,
}

/// 解析出的回复。
pub(crate) struct Parsed {
    pub content: String,
    pub finish: Finish,
    pub usage: Option<Usage>,
}

/// 2xx 但形状不对：说明与响应开头的摘录。
pub(crate) fn bad_shape(what: &str, problem: &str, v: &Value) -> RemoteError {
    let text = v.to_string();
    let head: String = text.chars().take(300).collect();
    RemoteError::BadResponse(format!("{what}: {problem}: {head}"))
}

/// 在本地拒绝（没有发出请求）：status 为 0。
pub(crate) fn local_rejection(message: &str) -> RemoteError {
    RemoteError::Rejected {
        status: 0,
        message: message.to_string(),
    }
}

pub(crate) struct HttpLlmClient {
    pub(crate) transport: Arc<Transport>,
}

impl LlmClient for HttpLlmClient {
    fn chat(
        &self,
        ep: &LlmEndpoint,
        req: &ChatRequest,
        cancel: &Cancel,
    ) -> Result<ChatReply, RemoteError> {
        if cancel.load(Ordering::SeqCst) {
            return Err(RemoteError::Cancelled);
        }
        let secret = ep.secret.as_ref();
        let policy = endpoint_policy(&ep.base_url)?;
        let (what, retryable, prepared) = match ep.protocol {
            LlmProtocol::OpenAi => (
                "openai chat",
                openai::RETRYABLE,
                openai::chat_request(ep, req, policy)?,
            ),
            LlmProtocol::Anthropic => (
                "anthropic messages",
                anthropic::RETRYABLE,
                anthropic::chat_request(ep, req, policy)?,
            ),
        };
        let _permit = self.transport.acquire(ep.limiter.as_ref(), cancel)?;
        let call = Call {
            what,
            timeout: ep.timeout,
            retry: ep.retry,
            retryable,
            should_retry_header: ep.protocol == LlmProtocol::Anthropic,
            not_found: &[404],
            secret,
        };
        let ok = self.transport.execute(&call, prepared.request, cancel)?;
        let body = parse_json_body(what, &ok.response.body, secret)?;
        let parsed = match ep.protocol {
            LlmProtocol::OpenAi => openai::parse_chat(&body),
            LlmProtocol::Anthropic => anthropic::parse_chat(&body),
        }
        .map_err(|e| redact_error(e, secret))?;
        tracing::debug!(
            what,
            model = %req.model,
            finish = ?parsed.finish,
            attempts = ok.attempts,
            latency_ms = ok.latency.as_millis() as u64,
            images = prepared.sent_images.len(),
            "chat reply"
        );
        Ok(ChatReply {
            content: parsed.content,
            finish: parsed.finish,
            usage: parsed.usage,
            latency: ok.latency,
            attempts: ok.attempts,
            sent_images: prepared.sent_images,
        })
    }

    fn list_models(
        &self,
        ep: &LlmEndpoint,
        cancel: &Cancel,
    ) -> Result<Vec<ModelListing>, RemoteError> {
        if cancel.load(Ordering::SeqCst) {
            return Err(RemoteError::Cancelled);
        }
        let secret = ep.secret.as_ref();
        let policy = endpoint_policy(&ep.base_url)?;
        let _permit = self.transport.acquire(ep.limiter.as_ref(), cancel)?;
        let mut call = Call {
            what: "openai models",
            timeout: ep.timeout,
            retry: ep.retry,
            retryable: openai::RETRYABLE,
            should_retry_header: false,
            not_found: &[404, 405],
            secret,
        };
        let models = match ep.protocol {
            LlmProtocol::OpenAi => {
                let request = openai::models_request(ep, policy)?;
                let ok = self.transport.execute(&call, request, cancel)?;
                let body = parse_json_body(call.what, &ok.response.body, secret)?;
                openai::parse_models(&body).map_err(|e| redact_error(e, secret))?
            }
            LlmProtocol::Anthropic => {
                call.what = "anthropic models";
                call.retryable = anthropic::RETRYABLE;
                call.should_retry_header = true;
                let mut all = Vec::new();
                let mut after: Option<String> = None;
                for _ in 0..MAX_MODEL_PAGES {
                    let request = anthropic::models_request(ep, policy.clone(), after.as_deref())?;
                    let ok = self.transport.execute(&call, request, cancel)?;
                    let body = parse_json_body(call.what, &ok.response.body, secret)?;
                    let (page, next) =
                        anthropic::parse_models_page(&body).map_err(|e| redact_error(e, secret))?;
                    all.extend(page);
                    match next {
                        Some(n) if after.as_deref() != Some(n.as_str()) => after = Some(n),
                        _ => break,
                    }
                }
                all
            }
        };
        Ok(normalize_models(models))
    }
}

/// 按 id 升序、去重（保留先出现的一项）、至多 [`MAX_MODELS`] 项；去掉空的 id。
pub(crate) fn normalize_models(mut models: Vec<ModelListing>) -> Vec<ModelListing> {
    models.retain(|m| !m.id.is_empty());
    models.sort_by(|a, b| a.id.cmp(&b.id));
    models.dedup_by(|later, earlier| later.id == earlier.id);
    models.truncate(MAX_MODELS);
    models
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_are_sorted_deduplicated_and_capped() {
        let m = |id: &str, owner: Option<&str>| ModelListing {
            id: id.into(),
            owned_by: owner.map(str::to_string),
        };
        let out = normalize_models(vec![
            m("b", Some("first")),
            m("a", None),
            m("", None),
            m("b", Some("second")),
        ]);
        assert_eq!(out, vec![m("a", None), m("b", Some("first"))]);
        let many: Vec<_> = (0..2500)
            .map(|i| m(&format!("m{i:05}"), None))
            .rev()
            .collect();
        let out = normalize_models(many);
        assert_eq!(out.len(), MAX_MODELS);
        assert_eq!(out[0].id, "m00000");
        assert_eq!(out[MAX_MODELS - 1].id, "m01999");
    }
}
