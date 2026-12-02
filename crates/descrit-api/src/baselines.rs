//! 基准：读取、人工提交、修订历史；NL 语言检测；提议的列表与直接拒绝。

use axum::Json;
use axum::extract::{RawQuery, State};
use descrit_app::{BaselineCommitRequest, ProposalAcceptance, ProposalRejection, nl_language};
use descrit_domain::{
    AssetId, BaselineContent, BatchVerdict, MAX_NL_CHARS, NlVerdict, ProposalId, ProposalStatus,
};
use descrit_query::{BaselineView, ProposalList, ProposalView, RevisionDetail, RevisionPage};
use serde::{Deserialize, Serialize};

use crate::error::{ApiError, ApiResult};
use crate::extract::{ApiJson, PathParam, PathParams2, asset_id, list_params, revision, ulid};
use crate::terms::{at_most, unique};
use crate::{ApiState, blocking};

/// `reject` 与 `accept` 的上限（契约 `maxItems`）。
const MAX_REJECTS: usize = 100;

/// 当前基准，补全 NL 语言判定。
pub(crate) fn baseline_view(s: &ApiState, id: &AssetId) -> ApiResult<BaselineView> {
    let mut view = s
        .queries
        .baseline(id)?
        .ok_or_else(|| ApiError::not_found(format!("asset {id}")))?;
    view.nl_language = view.content.nl.as_deref().map(nl_language);
    Ok(view)
}

pub async fn get_baseline(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
) -> ApiResult<Json<BaselineView>> {
    let id = asset_id(&raw)?;
    blocking(move || Ok(Json(baseline_view(&s, &id)?))).await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectBody {
    proposal_id: ProposalId,
    keys: Vec<String>,
}

/// 契约 `BaselineCommit`（按 action 区分）。
#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "snake_case", deny_unknown_fields)]
pub enum CommitBody {
    Verify {
        expected_revision: u64,
        content: BaselineContent,
        #[serde(default)]
        reject: Vec<RejectBody>,
        #[serde(default)]
        accept: Vec<RejectBody>,
    },
    SaveDraft {
        expected_revision: u64,
        content: BaselineContent,
        #[serde(default)]
        reject: Vec<RejectBody>,
        #[serde(default)]
        accept: Vec<RejectBody>,
    },
    Revert {
        expected_revision: u64,
        to_revision: u64,
    },
    Clear {
        expected_revision: u64,
    },
}

/// `reject` 或 `accept` 的一组（提议, keys）：至多 100 组，每组至少一个 key 且不重复。
fn entry_refs(list: Vec<RejectBody>, field: &str) -> ApiResult<Vec<(ProposalId, Vec<String>)>> {
    at_most(&list, MAX_REJECTS, field)?;
    list.into_iter()
        .enumerate()
        .map(|(i, r)| {
            if r.keys.is_empty() {
                return Err(ApiError::invalid_at(
                    format!("{field}[{i}].keys"),
                    "at least one key",
                ));
            }
            unique(&r.keys, &format!("{field}[{i}].keys"))?;
            Ok((r.proposal_id, r.keys))
        })
        .collect()
}

fn rejections(reject: Vec<RejectBody>) -> ApiResult<Vec<ProposalRejection>> {
    Ok(entry_refs(reject, "reject")?
        .into_iter()
        .map(|(proposal_id, keys)| ProposalRejection { proposal_id, keys })
        .collect())
}

fn acceptances(accept: Vec<RejectBody>) -> ApiResult<Vec<ProposalAcceptance>> {
    Ok(entry_refs(accept, "accept")?
        .into_iter()
        .map(|(proposal_id, keys)| ProposalAcceptance { proposal_id, keys })
        .collect())
}

#[derive(Serialize)]
pub struct CommitResultBody {
    changed: bool,
    baseline: BaselineView,
    /// 本次提交为抽检批次记录的结论（pass / fixed）
    batch_verdict: Option<BatchVerdict>,
}

pub async fn commit(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<CommitBody>,
) -> ApiResult<Json<CommitResultBody>> {
    let id = asset_id(&raw)?;
    let req = match body {
        CommitBody::Verify {
            expected_revision,
            content,
            reject,
            accept,
        } => BaselineCommitRequest::Verify {
            expected_revision,
            content,
            reject: rejections(reject)?,
            accept: acceptances(accept)?,
        },
        CommitBody::SaveDraft {
            expected_revision,
            content,
            reject,
            accept,
        } => BaselineCommitRequest::SaveDraft {
            expected_revision,
            content,
            reject: rejections(reject)?,
            accept: acceptances(accept)?,
        },
        CommitBody::Revert {
            expected_revision,
            to_revision,
        } => BaselineCommitRequest::Revert {
            expected_revision,
            to_revision,
        },
        CommitBody::Clear { expected_revision } => {
            BaselineCommitRequest::Clear { expected_revision }
        }
    };
    blocking(move || {
        let result = s.app.commit_baseline(&id, req)?;
        Ok(Json(CommitResultBody {
            changed: result.changed,
            baseline: baseline_view(&s, &id)?,
            batch_verdict: result.batch_verdict,
        }))
    })
    .await
}

pub async fn revisions(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<RevisionPage>> {
    let id = asset_id(&raw)?;
    // 修订历史没有 status 筛选：status 参数会被判为非法值
    let p = list_params(query.as_deref(), |_| None::<()>)?;
    blocking(move || {
        s.queries
            .revisions(&id, p.limit, p.cursor.as_deref())?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("asset {id}")))
    })
    .await
}

pub async fn revision_detail(
    State(s): State<ApiState>,
    PathParams2(raw_asset, raw_rev): PathParams2,
) -> ApiResult<Json<RevisionDetail>> {
    let id = asset_id(&raw_asset)?;
    let rev = revision(&raw_rev)?;
    blocking(move || {
        s.queries
            .revision(&id, rev)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("revision {rev} of asset {id}")))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NlLanguageRequest {
    text: String,
}

#[derive(Serialize)]
pub struct NlLanguageResult {
    verdict: NlVerdict,
}

pub async fn nl(ApiJson(body): ApiJson<NlLanguageRequest>) -> ApiResult<Json<NlLanguageResult>> {
    if body.text.chars().count() > MAX_NL_CHARS {
        return Err(ApiError::invalid_at(
            "text",
            format!("at most {MAX_NL_CHARS} characters"),
        ));
    }
    Ok(Json(NlLanguageResult {
        verdict: nl_language(&body.text),
    }))
}

pub async fn proposals(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    RawQuery(query): RawQuery,
) -> ApiResult<Json<ProposalList>> {
    let id = asset_id(&raw)?;
    let p = list_params(query.as_deref(), ProposalStatus::parse)?;
    blocking(move || {
        s.queries
            .proposals(&id, &p.statuses)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("asset {id}")))
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RejectRequest {
    #[serde(default)]
    keys: Option<Vec<String>>,
}

pub async fn reject(
    State(s): State<ApiState>,
    PathParam(raw): PathParam,
    ApiJson(body): ApiJson<RejectRequest>,
) -> ApiResult<Json<ProposalView>> {
    let id = ulid(&raw, ProposalId::parse, "proposal")?;
    if let Some(keys) = &body.keys {
        if keys.is_empty() {
            return Err(ApiError::invalid_at("keys", "at least one key"));
        }
        unique(keys, "keys")?;
    }
    blocking(move || {
        s.app.reject_proposal(id, body.keys)?;
        s.queries
            .proposal(id)?
            .map(Json)
            .ok_or_else(|| ApiError::not_found(format!("proposal {id}")))
    })
    .await
}
