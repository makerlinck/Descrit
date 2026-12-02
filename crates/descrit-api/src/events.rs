//! 实时事件：`GET /api/events` 升级为 WebSocket，服务端推送契约 `Event`。
//!
//! 以会话 cookie 建立的连接在会话过期后关闭：每隔 `session_sweep` 检查一次（默认 60 秒）。

use std::collections::HashMap;

use axum::Extension;
use axum::extract::State;
use axum::extract::ws::rejection::WebSocketUpgradeRejection;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::response::Response;
use descrit_app::Event;
use descrit_domain::{AssetId, BatchId, BuildId, DatasetId, JobId, ProfileId};
use descrit_query::JobView;
use serde::Serialize;
use tokio::sync::broadcast::error::RecvError;

use crate::auth::SessionId;
use crate::error::{ApiError, ApiResult};
use crate::{ApiState, auth, blocking};

#[derive(Serialize)]
struct BaselineRef {
    asset_id: AssetId,
    revision: u64,
}

#[derive(Serialize)]
#[serde(tag = "type")]
enum WireEvent {
    #[serde(rename = "job.updated")]
    JobUpdated { job: Box<JobView> },
    #[serde(rename = "assets.changed")]
    AssetsChanged { asset_ids: Vec<AssetId> },
    #[serde(rename = "collections.changed")]
    CollectionsChanged,
    #[serde(rename = "library.changed")]
    LibraryChanged,
    #[serde(rename = "baseline.changed")]
    BaselineChanged { items: Vec<BaselineRef> },
    #[serde(rename = "proposals.changed")]
    ProposalsChanged { asset_ids: Vec<AssetId> },
    #[serde(rename = "terms.changed")]
    TermsChanged,
    #[serde(rename = "settings.changed")]
    SettingsChanged,
    #[serde(rename = "reference_vocabularies.changed")]
    ReferenceVocabulariesChanged,
    #[serde(rename = "issues.changed")]
    IssuesChanged,
    #[serde(rename = "entities.changed")]
    EntitiesChanged,
    #[serde(rename = "review_batches.changed")]
    ReviewBatchesChanged { batch_ids: Vec<BatchId> },
    #[serde(rename = "datasets.changed")]
    DatasetsChanged { dataset_ids: Vec<DatasetId> },
    #[serde(rename = "builds.changed")]
    BuildsChanged {
        dataset_id: DatasetId,
        build_ids: Vec<BuildId>,
    },
    #[serde(rename = "profiles.changed")]
    ProfilesChanged { profile_ids: Vec<ProfileId> },
    #[serde(rename = "llm_providers.changed")]
    LlmProvidersChanged,
    #[serde(rename = "region_providers.changed")]
    RegionProvidersChanged,
    #[serde(rename = "prompts.changed")]
    PromptsChanged,
    #[serde(rename = "credentials.changed")]
    CredentialsChanged,
}

pub async fn subscribe(
    State(s): State<ApiState>,
    session: Option<Extension<SessionId>>,
    headers: HeaderMap,
    upgrade: Result<WebSocketUpgrade, WebSocketUpgradeRejection>,
) -> ApiResult<Response> {
    if !auth::handshake_origin_allowed(&s.hosts, &headers) {
        return Err(ApiError::forbidden("origin not allowed"));
    }
    let upgrade =
        upgrade.map_err(|e| ApiError::invalid(format!("websocket upgrade required: {e}")))?;
    let session = session.map(|Extension(id)| id.0);
    Ok(upgrade.on_upgrade(move |socket| forward(s, socket, session)))
}

/// 任务事件按 ID 补全为完整的 Job；任务已被删除时跳过。
async fn wire(s: &ApiState, event: Event) -> ApiResult<Option<WireEvent>> {
    Ok(Some(match event {
        Event::JobUpdated(id) => {
            let s = s.clone();
            match blocking(move || Ok(s.queries.job(id)?)).await? {
                Some(job) => WireEvent::JobUpdated { job: Box::new(job) },
                None => return Ok(None),
            }
        }
        Event::AssetsChanged(asset_ids) => WireEvent::AssetsChanged { asset_ids },
        Event::CollectionsChanged => WireEvent::CollectionsChanged,
        Event::LibraryChanged => WireEvent::LibraryChanged,
        Event::BaselineChanged(items) => WireEvent::BaselineChanged {
            items: items
                .into_iter()
                .map(|(asset_id, revision)| BaselineRef { asset_id, revision })
                .collect(),
        },
        Event::ProposalsChanged(asset_ids) => WireEvent::ProposalsChanged { asset_ids },
        Event::TermsChanged => WireEvent::TermsChanged,
        Event::SettingsChanged => WireEvent::SettingsChanged,
        Event::ReferenceVocabulariesChanged => WireEvent::ReferenceVocabulariesChanged,
        Event::IssuesChanged => WireEvent::IssuesChanged,
        Event::EntitiesChanged => WireEvent::EntitiesChanged,
        Event::ReviewBatchesChanged(batch_ids) => WireEvent::ReviewBatchesChanged { batch_ids },
        Event::DatasetsChanged(dataset_ids) => WireEvent::DatasetsChanged { dataset_ids },
        Event::BuildsChanged(dataset_id, build_ids) => WireEvent::BuildsChanged {
            dataset_id,
            build_ids,
        },
        Event::ProfilesChanged(profile_ids) => WireEvent::ProfilesChanged { profile_ids },
        Event::LlmProvidersChanged => WireEvent::LlmProvidersChanged,
        Event::RegionProvidersChanged => WireEvent::RegionProvidersChanged,
        Event::PromptsChanged => WireEvent::PromptsChanged,
        Event::CredentialsChanged => WireEvent::CredentialsChanged,
    }))
}

/// 每个连接记住的任务数上限（只用于去掉重复的 job.updated，超过时清空重来）。
const SENT_JOBS_MAX: usize = 256;

/// job.updated 按 ID 在发送时读取任务的当前状态：同一任务排队的几条事件（开始、各项进度、结束）在发送时
/// 若任务已经结束，读出的是同一个状态。与这个连接上一次发送的该任务的内容相同时不再发送。
fn duplicate_job_event(sent: &mut HashMap<JobId, String>, event: &WireEvent, text: &str) -> bool {
    let WireEvent::JobUpdated { job } = event else {
        return false;
    };
    if sent.get(&job.job_id).is_some_and(|last| last == text) {
        return true;
    }
    if sent.len() >= SENT_JOBS_MAX && !sent.contains_key(&job.job_id) {
        sent.clear();
    }
    sent.insert(job.job_id, text.to_string());
    false
}

async fn forward(s: ApiState, mut socket: WebSocket, session: Option<String>) {
    let mut rx = s.events.subscribe();
    let mut sent_jobs: HashMap<JobId, String> = HashMap::new();
    let mut sweep = tokio::time::interval(s.config.session_sweep);
    sweep.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        tokio::select! {
            received = rx.recv() => match received {
                Ok(event) => {
                    let (event, text) = match wire(&s, event).await {
                        Ok(Some(e)) => {
                            let text = serde_json::to_string(&e).expect("event serializes");
                            (e, text)
                        }
                        Ok(None) => continue,
                        Err(e) => {
                            tracing::warn!(error = %e.message, "failed to build event");
                            continue;
                        }
                    };
                    if duplicate_job_event(&mut sent_jobs, &event, &text) {
                        continue;
                    }
                    if socket.send(Message::Text(text.into())).await.is_err() {
                        break;
                    }
                }
                // 客户端跟不上时断开：重连后由客户端重新拉取可见数据
                Err(RecvError::Lagged(_)) | Err(RecvError::Closed) => break,
            },
            incoming = socket.recv() => match incoming {
                Some(Ok(Message::Close(_))) | None | Some(Err(_)) => break,
                Some(Ok(_)) => {} // 客户端不发送业务消息
            },
            // 会话过期后关闭连接（Bearer token 建立的连接不受影响）
            _ = sweep.tick(), if session.is_some() => {
                if !session.as_deref().is_some_and(|id| s.sessions.alive(id)) {
                    tracing::debug!("closing websocket of an expired session");
                    break;
                }
            }
        }
    }
    let _ = socket.send(Message::Close(None)).await;
}
