//! 调用记录（`annotation_calls`）与提示词预设的名称：任务项各步的记录、资源各步最近一次的记录、一条完整的记录。
//! 列表只读未压缩的摘要（`summary`），读取完整的记录时才解压；记录被替换的追踪在 `annotation_call_replacements`。

use std::io::Read;

use descrit_domain::prompt::{BUILTIN_NAME, PresetId};
use descrit_domain::{
    AssetId, CallAttempt, CallId, CallImage, CallOutcome, CallRecord, CallStep, CallSummary,
    JobError, JobId, JobParams, MAX_STORED_CALL_BYTES, ProposalId, Timestamp,
};
use flate2::read::DeflateDecoder;
use rusqlite::{Connection, OptionalExtension};
use serde::Serialize;

use crate::{Queries, QueryResult, data_err};

/// 契约 `CallSummary`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallSummaryView {
    pub call_id: CallId,
    pub asset_id: AssetId,
    pub step: CallStep,
    pub job_id: JobId,
    pub item_key: String,
    pub provider: String,
    pub provider_version: String,
    pub params_hash: String,
    pub started_at: Timestamp,
    pub finished_at: Timestamp,
    pub outcome: CallOutcome,
    pub error: Option<JobError>,
    pub attempt_count: u32,
    pub proposal_ids: Vec<ProposalId>,
}

/// 契约 `CallPrompt`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallPromptView {
    pub preset: PresetId,
    /// 预设现在的名称；预设已被删除时为 None
    pub name: Option<String>,
    pub version: u32,
    pub sha256: String,
    pub prompt_version: String,
    pub body_length: u32,
}

/// 契约 `CallRecord`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallRecordView {
    #[serde(flatten)]
    pub summary: CallSummaryView,
    pub prompt: Option<CallPromptView>,
    pub attempts: Vec<CallAttempt>,
    pub images: Vec<CallImage>,
    pub truncated: bool,
}

/// 契约 `CallSummaryList`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CallSummaryList {
    pub items: Vec<CallSummaryView>,
}

/// 契约 `JobItemCallStep.state`。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum JobItemCallState {
    Current,
    Superseded,
    None,
}

/// 契约 `JobItemCallStep`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobItemCallStepView {
    pub step: CallStep,
    pub state: JobItemCallState,
    pub call: Option<CallSummaryView>,
    pub superseded_by: Option<JobId>,
}

/// 契约 `JobItemCallList`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JobItemCallList {
    pub items: Vec<JobItemCallStepView>,
}

/// 解压并解析；解压后超过 [`MAX_STORED_CALL_BYTES`] 的视为损坏。
fn decompress(body: &[u8]) -> QueryResult<CallRecord> {
    let mut json = Vec::new();
    DeflateDecoder::new(body)
        .take(MAX_STORED_CALL_BYTES + 1)
        .read_to_end(&mut json)
        .map_err(data_err)?;
    if json.len() as u64 > MAX_STORED_CALL_BYTES {
        return Err(data_err(format!(
            "a call record inflates to more than {MAX_STORED_CALL_BYTES} bytes"
        )));
    }
    serde_json::from_slice(&json).map_err(data_err)
}

impl From<CallSummary> for CallSummaryView {
    fn from(s: CallSummary) -> Self {
        Self {
            call_id: s.call_id,
            asset_id: s.asset_id,
            step: s.step,
            job_id: s.job_id,
            item_key: s.item_key,
            provider: s.provider,
            provider_version: s.provider_version,
            params_hash: s.params_hash,
            started_at: s.started_at,
            finished_at: s.finished_at,
            outcome: s.outcome,
            error: s.error,
            attempt_count: s.attempt_count,
            proposal_ids: s.proposal_ids,
        }
    }
}

/// 预设现在的名称（内置预设为固定的名称）；用户预设已被删除时为 None。
pub(crate) fn preset_name(conn: &Connection, preset: PresetId) -> QueryResult<Option<String>> {
    match preset {
        PresetId::Builtin(_) => Ok(Some(BUILTIN_NAME.to_string())),
        PresetId::User(id) => Ok(conn
            .prepare_cached("SELECT name FROM prompt_presets WHERE id = ?1")?
            .query_row([id.to_string()], |r| r.get(0))
            .optional()?),
    }
}

/// 资源一步现在的记录的摘要（不解压完整的记录）。
fn current(conn: &Connection, asset: &str, step: CallStep) -> QueryResult<Option<CallSummary>> {
    let summary: Option<String> = conn
        .prepare_cached("SELECT summary FROM annotation_calls WHERE asset_id = ?1 AND step = ?2")?
        .query_row([asset, step.as_str()], |r| r.get(0))
        .optional()?;
    summary
        .map(|s| serde_json::from_str(&s).map_err(data_err))
        .transpose()
}

/// 任务项这一步的记录被替换时，替换它的记录所属的任务。
fn replaced_by(
    conn: &Connection,
    job: JobId,
    item_key: &str,
    step: CallStep,
) -> QueryResult<Option<JobId>> {
    let by: Option<String> = conn
        .prepare_cached(
            "SELECT replaced_by FROM annotation_call_replacements
              WHERE job_id = ?1 AND item_key = ?2 AND step = ?3",
        )?
        .query_row([job.to_string().as_str(), item_key, step.as_str()], |r| {
            r.get(0)
        })
        .optional()?;
    by.map(|b| JobId::parse(&b).map_err(data_err)).transpose()
}

impl Queries {
    /// 任务项各步的调用记录（按执行顺序，只含任务的 run 中有的远程步骤）；任务或任务项不存在时为 None。
    /// 非标注任务的项为空列表。
    pub fn job_item_calls(
        &self,
        job: JobId,
        item_key: &str,
    ) -> QueryResult<Option<JobItemCallList>> {
        self.with(|conn| {
            let params: Option<String> = conn
                .prepare_cached("SELECT params_json FROM jobs WHERE job_id = ?1")?
                .query_row([job.to_string()], |r| r.get(0))
                .optional()?;
            let Some(params) = params else {
                return Ok(None);
            };
            let item: Option<i64> = conn
                .prepare_cached("SELECT 1 FROM job_items WHERE job_id = ?1 AND item_key = ?2")?
                .query_row([job.to_string().as_str(), item_key], |r| r.get(0))
                .optional()?;
            if item.is_none() {
                return Ok(None);
            }
            let params: JobParams = serde_json::from_str(&params).map_err(data_err)?;
            let JobParams::Annotate {
                region,
                description,
                ..
            } = params
            else {
                return Ok(Some(JobItemCallList { items: Vec::new() }));
            };
            let steps = [
                (CallStep::Region, region.is_some()),
                (CallStep::Description, description.is_some()),
            ];
            let mut items = Vec::new();
            for (step, present) in steps {
                if !present {
                    continue;
                }
                // annotate 任务的 item_key 为资源的 asset_id
                let view = match current(conn, item_key, step)? {
                    Some(s) if s.job_id == job && s.item_key == item_key => JobItemCallStepView {
                        step,
                        state: JobItemCallState::Current,
                        call: Some(s.into()),
                        superseded_by: None,
                    },
                    // 写过、之后被替换（按写入的顺序记录）
                    _ => match replaced_by(conn, job, item_key, step)? {
                        Some(by) => JobItemCallStepView {
                            step,
                            state: JobItemCallState::Superseded,
                            call: None,
                            superseded_by: Some(by),
                        },
                        None => JobItemCallStepView {
                            step,
                            state: JobItemCallState::None,
                            call: None,
                            superseded_by: None,
                        },
                    },
                };
                items.push(view);
            }
            Ok(Some(JobItemCallList { items }))
        })
    }

    /// 资源各步最近一次的调用记录（按执行顺序）；资源不存在（含已被清除）时为 None，在回收站中照常返回。
    pub fn asset_calls(&self, asset: &AssetId) -> QueryResult<Option<CallSummaryList>> {
        self.with(|conn| {
            let exists: Option<i64> = conn
                .prepare_cached("SELECT 1 FROM assets WHERE asset_id = ?1")?
                .query_row([asset.as_str()], |r| r.get(0))
                .optional()?;
            if exists.is_none() {
                return Ok(None);
            }
            let mut items = Vec::new();
            for step in CallStep::ALL {
                if let Some(s) = current(conn, asset.as_str(), step)? {
                    items.push(s.into());
                }
            }
            Ok(Some(CallSummaryList { items }))
        })
    }

    /// 一条完整的调用记录；已被覆盖或随资源清除而删除时为 None。
    pub fn call(&self, id: CallId) -> QueryResult<Option<CallRecordView>> {
        self.with(|conn| {
            let body: Option<Vec<u8>> = conn
                .prepare_cached("SELECT body FROM annotation_calls WHERE call_id = ?1")?
                .query_row([id.to_string()], |r| r.get(0))
                .optional()?;
            let Some(body) = body else {
                return Ok(None);
            };
            let r = decompress(&body)?;
            let prompt = match &r.prompt {
                Some(p) => Some(CallPromptView {
                    preset: p.preset,
                    name: preset_name(conn, p.preset)?,
                    version: p.version,
                    sha256: p.sha256.clone(),
                    prompt_version: p.prompt_version.clone(),
                    body_length: p.body_length,
                }),
                None => None,
            };
            Ok(Some(CallRecordView {
                summary: r.summary().into(),
                prompt,
                attempts: r.attempts,
                images: r.images,
                truncated: r.truncated,
            }))
        })
    }
}
