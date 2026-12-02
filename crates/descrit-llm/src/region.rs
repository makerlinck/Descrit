//! [`RegionClient`] 的实现：区域提供方协议 `descrit.region.v1`（`contracts/region-provider.yaml`）。
//!
//! - `GET {base}/info`、`POST {base}/locate`；配置了凭据时带 `Authorization: Bearer <secret>`；
//! - 可重试的状态：429、500、502、503、504；404 为 `NotFound`；
//! - 图像按 [`crate::image`] 编码，`data` 为标准 base64（带填充，不带 data URL 前缀）。
//!
//! 响应宽容地解析（未声明的字段忽略）：
//! - `/info`：protocol 不是 `descrit.region.v1` 时为 `ProtocolUnsupported`（值在消息中）；缺少 protocol、model、
//!   max_queries，或取值不合协议（model 为空、max_queries 不在 1–256、max_image_edge 小于 64）为 `BadResponse`；
//!   可以为 null 的 revision、adapter、max_image_edge 缺少时按 null；
//! - `/locate`：缺少 model 或 results 为 `BadResponse`；不是对象、缺少 id、id 不是字符串或 status 无法识别的
//!   结果计入 `dropped_results`；`box` 不是 4 个有限数的框计入 `invalid_boxes`；score 不是 [0, 1] 内的有限数
//!   时为 None；text 不是字符串时为 None；不是 2 个有限数的点忽略。框的坐标原样保留（夹取、丢弃与去重在
//!   domain 中）。

use std::sync::Arc;
use std::sync::atomic::Ordering;

use descrit_app::{
    CallLog, Cancel, RegionCall, RegionClient, RegionEndpoint, RemoteError, RgbaImage, Secret,
};
use descrit_domain::{
    REGION_PROTOCOL, RegionBox, RegionInfo, RegionQuery, RegionReply, RegionResult, RegionStatus,
};
use descrit_net::{HeaderValue, Request, header};
use serde_json::{Map, Value, json};

use crate::image::encode_jpeg;
use crate::llm::{bad_shape, local_rejection, reply_error};
use crate::record::{FinishedBody, JsonBody, Scrub, sent_image};
use crate::transport::{
    Call, Recorder, Transport, endpoint_policy, join, json_headers, parse_json_body, secret_header,
};

pub(crate) const RETRYABLE: &[u16] = &[429, 500, 502, 503, 504];

pub(crate) struct HttpRegionClient {
    pub(crate) transport: Arc<Transport>,
}

fn call<'a>(ep: &RegionEndpoint, what: &'static str, scrub: &'a Scrub) -> Call<'a> {
    Call {
        what,
        timeout: ep.timeout,
        retry: ep.retry,
        retryable: RETRYABLE,
        should_retry_header: false,
        not_found: &[404],
        scrub,
    }
}

fn auth(request: &mut Request, secret: Option<&Secret>) -> Result<(), RemoteError> {
    if let Some(secret) = secret {
        request.headers.insert(
            header::AUTHORIZATION,
            secret_header(format!("Bearer {}", secret.expose()))?,
        );
    }
    Ok(())
}

impl RegionClient for HttpRegionClient {
    fn info(&self, ep: &RegionEndpoint, cancel: &Cancel) -> Result<RegionInfo, RemoteError> {
        if cancel.load(Ordering::SeqCst) {
            return Err(RemoteError::Cancelled);
        }
        let secret = ep.secret.as_ref();
        let mut request = Request::get(join(&ep.base_url, "/info"), endpoint_policy(&ep.base_url)?);
        request
            .headers
            .insert(header::ACCEPT, HeaderValue::from_static("application/json"));
        auth(&mut request, secret)?;
        let _permit = self.transport.acquire(ep.limiter.as_ref(), cancel)?;
        let scrub = Scrub::new(secret);
        let call = call(ep, "region info", &scrub);
        let ok = self.transport.execute(&call, request, None, cancel)?;
        let body = parse_json_body(call.what, &ok.response.body, &scrub)?;
        parse_info(&body).map_err(|e| reply_error(e, &scrub, &ok.response.body))
    }

    fn locate(
        &self,
        ep: &RegionEndpoint,
        image: &RgbaImage,
        max_edge: u32,
        queries: &[RegionQuery],
        max_boxes_per_query: u32,
        log: &mut CallLog,
        cancel: &Cancel,
    ) -> Result<RegionCall, RemoteError> {
        if cancel.load(Ordering::SeqCst) {
            return Err(RemoteError::Cancelled);
        }
        let secret = ep.secret.as_ref();
        let policy = endpoint_policy(&ep.base_url)?;
        let encoded = encode_jpeg(image, max_edge)?;
        let queries = serde_json::to_value(queries).map_err(|e| local_rejection(&e.to_string()))?;
        let body = json!({
            "protocol": REGION_PROTOCOL,
            "image": {
                "media_type": "image/jpeg",
                "data": encoded.base64(),
                "width": encoded.sent.width,
                "height": encoded.sent.height,
            },
            "queries": queries,
            "max_boxes_per_query": max_boxes_per_query,
        });
        let FinishedBody {
            sent,
            shown,
            images,
            scrub,
        } = JsonBody {
            value: body,
            images: vec![("/image/data".into(), sent_image(&encoded, max_edge))],
        }
        .finish(log, secret)?;
        let mut request = Request::post(join(&ep.base_url, "/locate"), policy, sent);
        json_headers(&mut request.headers);
        auth(&mut request, secret)?;
        let _permit = self.transport.acquire(ep.limiter.as_ref(), cancel)?;
        let call = call(ep, "region locate", &scrub);
        let mut recorder = Recorder {
            log,
            body: shown,
            images,
        };
        let ok = self
            .transport
            .execute(&call, request, Some(&mut recorder), cancel)?;
        let body = parse_json_body(call.what, &ok.response.body, &scrub)?;
        let reply = parse_locate(&body).map_err(|e| reply_error(e, &scrub, &ok.response.body))?;
        tracing::debug!(
            results = reply.results.len(),
            dropped_results = reply.dropped_results,
            invalid_boxes = reply.invalid_boxes,
            attempts = ok.attempts,
            latency_ms = ok.latency.as_millis() as u64,
            "region reply"
        );
        Ok(RegionCall {
            reply,
            sent_image: encoded.sent,
            latency: ok.latency,
            attempts: ok.attempts,
        })
    }

    fn encode_image(&self, image: &RgbaImage, max_edge: u32) -> Result<Vec<u8>, RemoteError> {
        encode_jpeg(image, max_edge).map(|e| e.jpeg)
    }
}

fn object<'a>(what: &str, v: &'a Value) -> Result<&'a Map<String, Value>, RemoteError> {
    v.as_object()
        .ok_or_else(|| bad_shape(what, "the response is not an object"))
}

/// 可以为 null 的字符串字段：缺少、null 或不是字符串时为 None。
fn opt_str(obj: &Map<String, Value>, key: &str) -> Option<String> {
    obj.get(key).and_then(Value::as_str).map(str::to_string)
}

pub(crate) fn parse_info(v: &Value) -> Result<RegionInfo, RemoteError> {
    const WHAT: &str = "region info";
    let obj = object(WHAT, v)?;
    let protocol = obj
        .get("protocol")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_shape(WHAT, "missing protocol"))?;
    // 值在消息中（替换回显的凭据之后至多 100 个字符，见 `reply_error`）
    if protocol != REGION_PROTOCOL {
        return Err(RemoteError::ProtocolUnsupported(protocol.to_string()));
    }
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|m| !m.trim().is_empty())
        .ok_or_else(|| bad_shape(WHAT, "missing or empty model"))?;
    let max_queries = obj
        .get("max_queries")
        .and_then(Value::as_u64)
        .filter(|n| (1..=256).contains(n))
        .ok_or_else(|| bad_shape(WHAT, "max_queries must be an integer in 1..=256"))?;
    let max_image_edge = match obj.get("max_image_edge") {
        None | Some(Value::Null) => None,
        Some(e) => Some(
            e.as_u64()
                .filter(|e| *e >= 64)
                .and_then(|e| u32::try_from(e).ok())
                .ok_or_else(|| {
                    bad_shape(WHAT, "max_image_edge must be null or an integer >= 64")
                })?,
        ),
    };
    Ok(RegionInfo {
        protocol: protocol.to_string(),
        model: model.to_string(),
        revision: opt_str(obj, "revision"),
        adapter: opt_str(obj, "adapter"),
        max_queries: max_queries as u32,
        max_image_edge,
    })
}

fn finite(v: &Value) -> Option<f64> {
    v.as_f64().filter(|x| x.is_finite())
}

fn parse_box(v: &Value) -> Option<RegionBox> {
    let obj = v.as_object()?;
    let coords = obj.get("box")?.as_array()?;
    let [a, b, c, d] = coords.as_slice() else {
        return None;
    };
    let bbox = [finite(a)?, finite(b)?, finite(c)?, finite(d)?];
    Some(RegionBox {
        bbox,
        score: obj
            .get("score")
            .and_then(finite)
            .filter(|s| (0.0..=1.0).contains(s)),
        text: opt_str(obj, "text"),
    })
}

fn parse_point(v: &Value) -> Option<[f64; 2]> {
    let [x, y] = v.as_array()?.as_slice() else {
        return None;
    };
    Some([finite(x)?, finite(y)?])
}

pub(crate) fn parse_locate(v: &Value) -> Result<RegionReply, RemoteError> {
    const WHAT: &str = "region locate";
    let obj = object(WHAT, v)?;
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .ok_or_else(|| bad_shape(WHAT, "missing model"))?;
    let raw = obj
        .get("results")
        .and_then(Value::as_array)
        .ok_or_else(|| bad_shape(WHAT, "missing results"))?;
    let mut results = Vec::with_capacity(raw.len());
    let mut dropped_results = 0u32;
    let mut invalid_boxes = 0u32;
    for r in raw {
        let Some(ro) = r.as_object() else {
            dropped_results += 1;
            continue;
        };
        let (Some(id), Some(status)) = (
            ro.get("id").and_then(Value::as_str),
            ro.get("status")
                .and_then(Value::as_str)
                .and_then(RegionStatus::parse),
        ) else {
            dropped_results += 1;
            continue;
        };
        let mut boxes = Vec::new();
        for b in ro
            .get("boxes")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
        {
            match parse_box(b) {
                Some(rb) => boxes.push(rb),
                None => invalid_boxes += 1,
            }
        }
        let points = ro
            .get("points")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(parse_point)
            .collect();
        results.push(RegionResult {
            id: id.to_string(),
            status,
            boxes,
            points,
            message: opt_str(ro, "message"),
        });
    }
    Ok(RegionReply {
        model: model.to_string(),
        revision: opt_str(obj, "revision"),
        results,
        dropped_results,
        invalid_boxes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn info_is_validated() {
        let info = parse_info(&json!({
            "protocol": "descrit.region.v1", "model": "LocateAnything-3B", "revision": "abc",
            "adapter": null, "max_queries": 32, "max_image_edge": 1280, "extra": true
        }))
        .unwrap();
        assert_eq!(
            info,
            RegionInfo {
                protocol: REGION_PROTOCOL.into(),
                model: "LocateAnything-3B".into(),
                revision: Some("abc".into()),
                adapter: None,
                max_queries: 32,
                max_image_edge: Some(1280),
            }
        );
        // 可以为 null 的字段缺少时按 null
        let info = parse_info(&json!({
            "protocol": "descrit.region.v1", "model": "m", "max_queries": 1
        }))
        .unwrap();
        assert_eq!((info.revision, info.max_image_edge), (None, None));
        assert_eq!(
            parse_info(&json!({"protocol": "descrit.region.v2", "model": "m"})),
            Err(RemoteError::ProtocolUnsupported("descrit.region.v2".into()))
        );
        for bad in [
            json!({"model": "m", "max_queries": 1}),
            json!({"protocol": "descrit.region.v1", "max_queries": 1}),
            json!({"protocol": "descrit.region.v1", "model": " ", "max_queries": 1}),
            json!({"protocol": "descrit.region.v1", "model": "m"}),
            json!({"protocol": "descrit.region.v1", "model": "m", "max_queries": 0}),
            json!({"protocol": "descrit.region.v1", "model": "m", "max_queries": 257}),
            json!({"protocol": "descrit.region.v1", "model": "m", "max_queries": 2, "max_image_edge": 32}),
            json!([1, 2]),
        ] {
            assert!(
                matches!(parse_info(&bad), Err(RemoteError::BadResponse(_))),
                "{bad}"
            );
        }
    }

    #[test]
    fn locate_results_are_parsed_leniently() {
        let reply = parse_locate(&json!({
            "model": "m", "revision": null,
            "results": [
                {"id": "q1", "status": "ok", "boxes": [
                    {"box": [0.1, 0.2, 0.5, 0.6], "score": 0.8},
                    {"box": [-0.2, 0.1, 1.3, 0.5], "score": 1.5, "text": "  hi "},
                    {"box": [0.1, 0.2, 0.5]},
                    {"box": [0.1, "x", 0.5, 0.6]},
                    {"nobox": true},
                    "not an object",
                    {"box": [0.6, 0.2, 0.1, 0.5], "score": -0.1, "text": 7}
                ], "points": [[0.5, 0.5], [1], "x", [0.1, 0.2, 0.3]]},
                {"id": "q2", "status": "empty"},
                {"id": "q3", "status": "error", "message": "truncated", "boxes": "nope"},
                {"status": "ok"},
                {"id": 5, "status": "ok"},
                {"id": "q4", "status": "maybe"},
                {"id": "q5"},
                "garbage"
            ]
        }))
        .unwrap();
        assert_eq!(reply.model, "m");
        assert_eq!(reply.revision, None);
        assert_eq!(reply.dropped_results, 5);
        assert_eq!(reply.invalid_boxes, 4);
        assert_eq!(reply.results.len(), 3);
        let q1 = &reply.results[0];
        assert_eq!(q1.status, RegionStatus::Ok);
        assert_eq!(
            q1.boxes,
            vec![
                RegionBox {
                    bbox: [0.1, 0.2, 0.5, 0.6],
                    score: Some(0.8),
                    text: None
                },
                // 坐标原样保留；越界的 score 为 None；text 不清理
                RegionBox {
                    bbox: [-0.2, 0.1, 1.3, 0.5],
                    score: None,
                    text: Some("  hi ".into())
                },
                RegionBox {
                    bbox: [0.6, 0.2, 0.1, 0.5],
                    score: None,
                    text: None
                },
            ]
        );
        assert_eq!(q1.points, vec![[0.5, 0.5]]);
        assert_eq!(reply.results[1].status, RegionStatus::Empty);
        assert!(reply.results[1].boxes.is_empty());
        assert_eq!(reply.results[2].message.as_deref(), Some("truncated"));
        assert!(reply.results[2].boxes.is_empty());

        assert!(matches!(
            parse_locate(&json!({"results": []})),
            Err(RemoteError::BadResponse(_))
        ));
        assert!(matches!(
            parse_locate(&json!({"model": "m"})),
            Err(RemoteError::BadResponse(_))
        ));
    }
}
