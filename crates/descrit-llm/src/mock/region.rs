//! 区域提供方的 mock：协议 `descrit.region.v1` 的 `/info` 与 `/locate`。
//!
//! 提供方级的行为按 base_url 的路径前缀选择（[`MockRegion::url`]）：`{base}/info` 与 `{base}/locate` 为默认行为，
//! `{base}/<segment>/info` 与 `{base}/<segment>/locate` 为 [`RegionBehavior::segment`] 对应的行为；未知的前缀 404。
//!
//! `/locate` 校验请求的形态（不对时 400 并记入 [`MockStats::shape_errors`]）：字段与契约一致、没有多余的字段；
//! protocol 为 `descrit.region.v1`；图像为 `image/jpeg`、标准 base64（带填充，没有 data URL 前缀），
//! 宽高与 JPEG 本身一致；1 到 `max_queries` 个查询，id 为 1–16 个字符，text 为 1–200 个字符，kind 合法；
//! `max_boxes_per_query` 在 1–16。配置了 `api_key` 时要求 `Authorization: Bearer <api_key>`（不符时 401，
//! 回显收到的值）。单张图片的场景按颜色选择（[`RegionScenario`]）。

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::Response;
use descrit_domain::{REGION_PROTOCOL, RegionQueryKind};
use serde_json::{Value, json};

use super::scenario::{Query, RegionScenario, region_results};
use super::{MockStats, Server, error, jpeg_top_left, lock, record, respond};

/// mock 报告的模型与版本。
pub const MOCK_REGION_MODEL: &str = "mock-region";
pub const MOCK_REGION_REVISION: &str = "mock-1";

/// 提供方级的行为（按 base_url 的路径前缀选择）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum RegionBehavior {
    /// 没有前缀：正常
    Default,
    /// `slow`：延迟 500 ms 后正常
    Slow,
    /// `hang`：不返回（10 分钟后 504），直到客户端断开或服务器关闭
    Hang,
    /// `429`：总是 429（`Retry-After: 1`）
    RateLimited,
    /// `429-once`：`/info` 与 `/locate` 各自第一次 429（`Retry-After: 3`），之后正常
    RateLimitedOnce,
    /// `401`：总是 401（回显收到的凭据）
    Unauthorized,
    /// `500`：总是 500
    ServerError,
    /// `503`：总是 503（`Retry-After: 2`）
    Unavailable,
    /// `garbage`：200，响应体不是 JSON
    Garbage,
    /// `oversized`：200，响应体 5 MiB（超过客户端的上限）
    Oversized,
    /// `old-protocol`：`/info` 报告 `descrit.region.v0`
    OldProtocol,
    /// `info-missing`：`/info` 缺少 max_queries
    InfoMissingFields,
}

impl RegionBehavior {
    pub const ALL: [RegionBehavior; 12] = [
        Self::Default,
        Self::Slow,
        Self::Hang,
        Self::RateLimited,
        Self::RateLimitedOnce,
        Self::Unauthorized,
        Self::ServerError,
        Self::Unavailable,
        Self::Garbage,
        Self::Oversized,
        Self::OldProtocol,
        Self::InfoMissingFields,
    ];

    /// 路径前缀（默认行为为空串）。
    pub fn segment(self) -> &'static str {
        match self {
            Self::Default => "",
            Self::Slow => "slow",
            Self::Hang => "hang",
            Self::RateLimited => "429",
            Self::RateLimitedOnce => "429-once",
            Self::Unauthorized => "401",
            Self::ServerError => "500",
            Self::Unavailable => "503",
            Self::Garbage => "garbage",
            Self::Oversized => "oversized",
            Self::OldProtocol => "old-protocol",
            Self::InfoMissingFields => "info-missing",
        }
    }

    fn from_segment(segment: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|b| b.segment() == segment)
    }
}

/// 区域 mock 的选项。
#[derive(Clone, Debug)]
pub struct MockRegionOptions {
    /// 0：随机端口
    pub port: u16,
    /// Some：要求 `Authorization: Bearer <api_key>`
    pub api_key: Option<String>,
    /// `/info` 报告的 max_queries（也是 `/locate` 接受的上限）
    pub max_queries: u32,
    /// `/info` 报告的 max_image_edge
    pub max_image_edge: Option<u32>,
}

impl Default for MockRegionOptions {
    fn default() -> Self {
        Self {
            port: 0,
            api_key: None,
            max_queries: 32,
            max_image_edge: Some(1280),
        }
    }
}

struct RegionState {
    stats: Arc<MockStats>,
    options: MockRegionOptions,
    /// `429-once` 已经限流过的操作（`info`、`locate`）
    limited_once: Mutex<HashSet<String>>,
}

/// 区域提供方的 mock 服务器（drop 时关闭）。
pub struct MockRegion {
    server: Server,
    state: Arc<RegionState>,
}

impl MockRegion {
    pub fn start() -> std::io::Result<Self> {
        Self::start_with(MockRegionOptions::default())
    }

    pub fn start_with(options: MockRegionOptions) -> std::io::Result<Self> {
        let port = options.port;
        let state = Arc::new(RegionState {
            stats: Arc::new(MockStats::default()),
            options,
            limited_once: Mutex::new(HashSet::new()),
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

    /// 默认行为的 base_url：`http://127.0.0.1:<port>`。
    pub fn base_url(&self) -> String {
        self.server.base_url()
    }

    /// 某个行为的 base_url：`{base}/<segment>`。
    pub fn url(&self, behavior: RegionBehavior) -> String {
        match behavior {
            RegionBehavior::Default => self.base_url(),
            b => format!("{}/{}", self.base_url(), b.segment()),
        }
    }

    pub fn stats(&self) -> &MockStats {
        &self.state.stats
    }

    /// 清空统计与 `429-once` 的状态。
    pub fn reset(&self) {
        self.state.stats.reset();
        lock(&self.state.limited_once).clear();
    }
}

async fn handle(
    State(state): State<Arc<RegionState>>,
    method: Method,
    uri: Uri,
    headers: HeaderMap,
    body: Bytes,
) -> Response {
    let flight = state.stats.begin(record(&method, &uri, &headers, &body));
    let response = route(&state, &method, uri.path(), &headers, &body).await;
    flight.done(response.status().as_u16());
    response
}

async fn route(
    state: &RegionState,
    method: &Method,
    path: &str,
    headers: &HeaderMap,
    body: &[u8],
) -> Response {
    let not_found = || error(404, "not_found", &format!("no route for {path}"), &[]);
    let Some((prefix, op)) = path.rsplit_once('/') else {
        return not_found();
    };
    let behavior = match prefix.strip_prefix('/') {
        None if prefix.is_empty() => RegionBehavior::Default,
        Some(segment) => match RegionBehavior::from_segment(segment) {
            Some(b) if b != RegionBehavior::Default => b,
            _ => return not_found(),
        },
        None => return not_found(),
    };
    let expected = match op {
        "info" => Method::GET,
        "locate" => Method::POST,
        _ => return not_found(),
    };
    if *method != expected {
        return error(405, "method_not_allowed", "method not allowed", &[]);
    }
    let presented = headers
        .get("authorization")
        .map(|v| String::from_utf8_lossy(v.as_bytes()).into_owned())
        .unwrap_or_default();
    let presented = presented
        .strip_prefix("Bearer ")
        .unwrap_or(&presented)
        .to_string();
    let unauthorized = || {
        error(
            401,
            "unauthorized",
            &format!("invalid credential: {presented}"),
            &[],
        )
    };
    if let Some(key) = &state.options.api_key
        && presented != *key
    {
        return unauthorized();
    }
    match behavior {
        RegionBehavior::Slow => tokio::time::sleep(Duration::from_millis(500)).await,
        RegionBehavior::Hang => {
            tokio::time::sleep(Duration::from_secs(600)).await;
            return error(504, "timeout", "the mock stopped hanging", &[]);
        }
        RegionBehavior::RateLimited => {
            return error(
                429,
                "rate_limited",
                "rate limited",
                &[("retry-after", "1".into())],
            );
        }
        RegionBehavior::RateLimitedOnce => {
            let first = lock(&state.limited_once).insert(op.to_string());
            if first {
                return error(
                    429,
                    "rate_limited",
                    "rate limited (once)",
                    &[("retry-after", "3".into())],
                );
            }
        }
        RegionBehavior::Unauthorized => return unauthorized(),
        RegionBehavior::ServerError => return error(500, "internal", "internal error", &[]),
        RegionBehavior::Unavailable => {
            return error(
                503,
                "unavailable",
                "the model is loading",
                &[("retry-after", "2".into())],
            );
        }
        RegionBehavior::Garbage => return respond(200, &[], "this is not json {"),
        RegionBehavior::Oversized => {
            let pad = "x".repeat(5 << 20);
            let body =
                json!({"model": MOCK_REGION_MODEL, "revision": null, "results": [], "pad": pad});
            return respond(200, &[], body.to_string());
        }
        _ => {}
    }
    if op == "info" {
        return info(state, behavior);
    }
    match validate_locate(body, state.options.max_queries) {
        Ok((queries, pixel)) => {
            let scenario = RegionScenario::from_color(pixel);
            let body = json!({
                "model": MOCK_REGION_MODEL,
                "revision": MOCK_REGION_REVISION,
                "results": region_results(scenario, &queries),
            });
            respond(200, &[], body.to_string())
        }
        Err(reason) => {
            let r = error(400, "invalid_request", &reason, &[]);
            state.stats.shape_error(reason);
            r
        }
    }
}

fn info(state: &RegionState, behavior: RegionBehavior) -> Response {
    let o = &state.options;
    let body = match behavior {
        RegionBehavior::OldProtocol => json!({
            "protocol": "descrit.region.v0", "model": MOCK_REGION_MODEL, "revision": MOCK_REGION_REVISION,
            "adapter": "descrit-mock", "max_queries": o.max_queries, "max_image_edge": o.max_image_edge,
        }),
        RegionBehavior::InfoMissingFields => json!({
            "protocol": REGION_PROTOCOL, "model": MOCK_REGION_MODEL,
        }),
        _ => json!({
            "protocol": REGION_PROTOCOL, "model": MOCK_REGION_MODEL, "revision": MOCK_REGION_REVISION,
            "adapter": "descrit-mock", "max_queries": o.max_queries, "max_image_edge": o.max_image_edge,
        }),
    };
    respond(200, &[], body.to_string())
}

fn exact_keys(v: &Value, keys: &[&str], what: &str) -> Result<(), String> {
    let obj = v
        .as_object()
        .ok_or_else(|| format!("{what} must be an object"))?;
    if let Some(k) = obj.keys().find(|k| !keys.contains(&k.as_str())) {
        return Err(format!("unexpected field {k} in {what}"));
    }
    if let Some(k) = keys.iter().find(|k| !obj.contains_key(**k)) {
        return Err(format!("missing field {k} in {what}"));
    }
    Ok(())
}

fn validate_locate(body: &[u8], max_queries: u32) -> Result<(Vec<Query>, [u8; 3]), String> {
    let v: Value =
        serde_json::from_slice(body).map_err(|e| format!("the body is not JSON: {e}"))?;
    exact_keys(
        &v,
        &["protocol", "image", "queries", "max_boxes_per_query"],
        "the request",
    )?;
    if v["protocol"] != REGION_PROTOCOL {
        return Err(format!("protocol must be {REGION_PROTOCOL}"));
    }
    let image = &v["image"];
    exact_keys(image, &["media_type", "data", "width", "height"], "image")?;
    if image["media_type"] != "image/jpeg" {
        return Err("image.media_type must be image/jpeg".into());
    }
    let data = image["data"]
        .as_str()
        .ok_or("image.data must be a string")?;
    let (pixel, (w, h)) = jpeg_top_left(data)?;
    if image["width"].as_u64() != Some(u64::from(w))
        || image["height"].as_u64() != Some(u64::from(h))
    {
        return Err(format!(
            "image.width/height ({}, {}) do not match the JPEG ({w}x{h})",
            image["width"], image["height"]
        ));
    }
    let raw = v["queries"].as_array().ok_or("queries must be an array")?;
    if raw.is_empty() || raw.len() > max_queries as usize {
        return Err(format!(
            "queries must have 1..={max_queries} items, got {}",
            raw.len()
        ));
    }
    let mut queries = Vec::with_capacity(raw.len());
    for (i, q) in raw.iter().enumerate() {
        exact_keys(q, &["id", "text", "kind"], &format!("queries[{i}]"))?;
        let id = q["id"]
            .as_str()
            .filter(|s| (1..=16).contains(&s.chars().count()))
            .ok_or_else(|| format!("queries[{i}].id must have 1..=16 characters"))?;
        q["text"]
            .as_str()
            .filter(|s| (1..=200).contains(&s.chars().count()))
            .ok_or_else(|| format!("queries[{i}].text must have 1..=200 characters"))?;
        let kind = q["kind"]
            .as_str()
            .filter(|k| RegionQueryKind::parse(k).is_some())
            .ok_or_else(|| format!("queries[{i}].kind is not a query kind"))?;
        queries.push(Query {
            id: id.to_string(),
            kind: kind.to_string(),
        });
    }
    if !v["max_boxes_per_query"]
        .as_u64()
        .is_some_and(|n| (1..=16).contains(&n))
    {
        return Err("max_boxes_per_query must be an integer in 1..=16".into());
    }
    Ok((queries, pixel))
}
