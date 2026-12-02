//! 标注任务的调用记录（docs/05 §6.5）：每个资源的每个远程步骤（区域定位、画面描述）最近一次实际发出了什么、
//! 收到了什么。记录整条以 JSON 保存（[`CallRecord`]），接口按契约 `CallRecord` 返回（预设的名称在读取时补上，
//! 重新生成图像用的解码长边不返回）。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::prompt::PresetId;
use crate::{AssetId, CallId, JobError, JobId, ProposalId, Timestamp};

/// 每次的回复体、提取出的正文与思考链各自的上限（UTF-8 字节）。
pub const MAX_CALL_TEXT_BYTES: usize = 256 * 1024;
/// 整条记录（未压缩的 JSON）的上限（请求体不截短，所以记录可能略超）。
pub const MAX_CALL_RECORD_BYTES: usize = 2 * 1024 * 1024;
/// 读取保存的记录时解压的上限（防御损坏的数据；记录以 2 MiB 为限，只有请求体可能使它略超）。存储与查询共用。
pub const MAX_STORED_CALL_BYTES: u64 = 8 * 1024 * 1024;

/// 字节的 SHA-256（小写十六进制）。
pub fn sha256_of(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// 把文本截短到至多 `max_bytes` 个字节（不截断在字符中间）；返回是否截短了。
pub fn truncate_utf8(text: &mut String, max_bytes: usize) -> bool {
    if text.len() <= max_bytes {
        return false;
    }
    let mut end = max_bytes;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text.truncate(end);
    true
}

/// 调用远程提供方的步骤（契约 `CallStep`），按执行的顺序。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallStep {
    Region,
    Description,
}

impl CallStep {
    pub const ALL: [CallStep; 2] = [Self::Region, Self::Description];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Region => "region",
            Self::Description => "description",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// 这一步的结果（契约 `CallOutcome`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallOutcome {
    Ok,
    Failed,
    Cancelled,
}

impl CallOutcome {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }
}

/// 一次 HTTP 尝试的类型（契约 `CallAttemptKind`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallAttemptKind {
    /// 这一步的第一个请求
    Initial,
    /// 传输重试（请求与前一次尝试相同）
    Retry,
    /// 描述的修复轮
    Repair,
}

/// 对 LLM 回复的解析结论（契约 `LlmReplyVerdict`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LlmReplyVerdict {
    Ok,
    Refused,
    Truncated,
    NotJson,
    NlMissing,
    TooLong,
    NotEnglish,
}

/// 契约 `CallRequest`。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallRequest {
    pub method: String,
    /// base_url 加接口路径（不含凭据）
    pub url: String,
    /// 请求体的原文，图像数据所在的 JSON 字符串换成 `{"$image": <index>}`
    pub body: String,
}

/// 契约 `CallResponse`。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallResponse {
    pub status: Option<u16>,
    /// 没有收到完整的响应时的说明（不含凭据）
    pub error: Option<String>,
    pub latency_ms: f64,
    /// 回复体（按 UTF-8 宽容解码，至多 [`MAX_CALL_TEXT_BYTES`]）
    pub body: Option<String>,
    /// 回复体原本的字节数
    pub body_bytes: u64,
    pub truncated: bool,
}

/// 用量（契约 `CallExtraction.usage`）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
}

/// 从 LLM 的回复中取出的部分（契约 `CallExtraction`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallExtraction {
    pub content: Option<String>,
    pub reasoning: Option<String>,
    pub finish: Option<String>,
    pub usage: Option<CallUsage>,
    pub verdict: LlmReplyVerdict,
    pub truncated: bool,
}

impl CallExtraction {
    /// 正文与思考链各自截短到 [`MAX_CALL_TEXT_BYTES`]。回显的凭据与图像数据由调用方先替换，再交给这里截短。
    pub fn new(
        content: Option<String>,
        reasoning: Option<String>,
        finish: Option<String>,
        usage: Option<CallUsage>,
        verdict: LlmReplyVerdict,
    ) -> Self {
        let mut out = Self {
            content,
            reasoning,
            finish,
            usage,
            verdict,
            truncated: false,
        };
        for text in [&mut out.content, &mut out.reasoning].into_iter().flatten() {
            if truncate_utf8(text, MAX_CALL_TEXT_BYTES) {
                out.truncated = true;
            }
        }
        out
    }
}

/// 一次 HTTP 尝试（契约 `CallAttempt`）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallAttempt {
    pub kind: CallAttemptKind,
    pub started_at: Timestamp,
    pub request: CallRequest,
    pub response: CallResponse,
    pub extracted: Option<CallExtraction>,
}

/// 发送的一张图像（契约 `CallImage`）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallImage {
    pub index: u32,
    pub media_type: String,
    pub width: u32,
    pub height: u32,
    pub bytes: u64,
    pub sha256: String,
    /// 这一步的长边上限（只缩小不放大）
    pub max_edge: u32,
}

/// 画面描述所用的提示词（契约 `CallPrompt` 中不随预设之后的修改而变的部分；名称在读取时补上）。
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallPrompt {
    pub preset: PresetId,
    pub version: u32,
    pub sha256: String,
    pub prompt_version: String,
    /// 正文的长度（UTF-16 码元）
    pub body_length: u32,
}

/// 一个资源一步的完整调用记录（保存的形式）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallRecord {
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
    pub proposal_ids: Vec<ProposalId>,
    pub prompt: Option<CallPrompt>,
    pub attempts: Vec<CallAttempt>,
    pub images: Vec<CallImage>,
    /// 整条记录超过上限而截短了回复体或思考链
    pub truncated: bool,
    /// 解码原图时的长边上限（重新生成发送的图像用；不在接口中返回）
    pub decode_edge: u32,
}

impl CallRecord {
    /// 未压缩的 JSON 的长度。
    pub fn json_len(&self) -> usize {
        serde_json::to_vec(self).map_or(0, |v| v.len())
    }

    /// 整条记录（未压缩的 JSON）超过 [`MAX_CALL_RECORD_BYTES`] 时：从最早的尝试起依次截短回复体，仍然超出时再
    /// 依次截短提取出的思考链，然后是正文；截短的部分各自标记，整条记录标记 truncated。请求体不截短。
    ///
    /// 文本中每个字节在 JSON 中至少占一个字节，所以截短 n 个字节至少让 JSON 短 n 个字节。
    pub fn enforce_limit(&mut self) {
        let mut size = self.json_len();
        for part in [Part::Body, Part::Reasoning, Part::Content] {
            for i in 0..self.attempts.len() {
                if size <= MAX_CALL_RECORD_BYTES {
                    return;
                }
                let attempt = &mut self.attempts[i];
                let (text, flag) = match part {
                    Part::Body => (
                        attempt.response.body.as_mut(),
                        &mut attempt.response.truncated,
                    ),
                    Part::Reasoning | Part::Content => {
                        let Some(e) = attempt.extracted.as_mut() else {
                            continue;
                        };
                        let text = if part == Part::Reasoning {
                            e.reasoning.as_mut()
                        } else {
                            e.content.as_mut()
                        };
                        (text, &mut e.truncated)
                    }
                };
                let Some(text) = text else {
                    continue;
                };
                let keep = text.len().saturating_sub(size - MAX_CALL_RECORD_BYTES);
                if truncate_utf8(text, keep) {
                    *flag = true;
                    self.truncated = true;
                    size = self.json_len();
                }
            }
        }
    }

    /// 摘要（列表接口的字段；单独保存，读取列表时不解压完整记录）。
    pub fn summary(&self) -> CallSummary {
        CallSummary {
            call_id: self.call_id,
            asset_id: self.asset_id.clone(),
            step: self.step,
            job_id: self.job_id,
            item_key: self.item_key.clone(),
            provider: self.provider.clone(),
            provider_version: self.provider_version.clone(),
            params_hash: self.params_hash.clone(),
            started_at: self.started_at,
            finished_at: self.finished_at,
            outcome: self.outcome,
            error: self.error.clone(),
            attempt_count: self.attempts.len() as u32,
            proposal_ids: self.proposal_ids.clone(),
        }
    }
}

/// [`CallRecord::enforce_limit`] 依次截短的部分。
#[derive(Clone, Copy, PartialEq, Eq)]
enum Part {
    Body,
    Reasoning,
    Content,
}

/// 调用记录的摘要（契约 `CallSummary`）。
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallSummary {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn ts(ms: i64) -> Timestamp {
        Timestamp::from_unix_millis(ms)
    }

    fn attempt(body: &str, reasoning: Option<&str>) -> CallAttempt {
        CallAttempt {
            kind: CallAttemptKind::Initial,
            started_at: ts(1),
            request: CallRequest {
                method: "POST".into(),
                url: "http://127.0.0.1:1/v1/chat/completions".into(),
                body: "{}".into(),
            },
            response: CallResponse {
                status: Some(200),
                error: None,
                latency_ms: 12.5,
                body: Some(body.into()),
                body_bytes: body.len() as u64,
                truncated: false,
            },
            extracted: Some(CallExtraction::new(
                Some("{}".into()),
                reasoning.map(str::to_string),
                Some("stop".into()),
                None,
                LlmReplyVerdict::Ok,
            )),
        }
    }

    fn record(attempts: Vec<CallAttempt>) -> CallRecord {
        CallRecord {
            call_id: CallId(ulid::Ulid(1)),
            asset_id: AssetId::parse(&"a".repeat(64)).unwrap(),
            step: CallStep::Description,
            job_id: JobId(ulid::Ulid(2)),
            item_key: "a".repeat(64),
            provider: "llm:local/m".into(),
            provider_version: "m@-".into(),
            params_hash: "0".repeat(64),
            started_at: ts(1),
            finished_at: ts(2),
            outcome: CallOutcome::Ok,
            error: None,
            proposal_ids: vec![],
            prompt: None,
            attempts,
            images: vec![],
            truncated: false,
            decode_edge: 2048,
        }
    }

    #[test]
    fn texts_are_truncated_at_char_boundaries() {
        let mut s = "ab字".to_string();
        assert!(truncate_utf8(&mut s, 4), "字 占 3 个字节，不截断在中间");
        assert_eq!(s, "ab");
        let mut s = "abc".to_string();
        assert!(!truncate_utf8(&mut s, 3));
        let e = CallExtraction::new(
            Some("x".repeat(MAX_CALL_TEXT_BYTES + 1)),
            Some("思".repeat(MAX_CALL_TEXT_BYTES)),
            None,
            None,
            LlmReplyVerdict::NotJson,
        );
        assert!(e.truncated);
        assert_eq!(e.content.unwrap().len(), MAX_CALL_TEXT_BYTES);
        assert!(e.reasoning.unwrap().len() <= MAX_CALL_TEXT_BYTES);
    }

    #[test]
    fn oversized_records_cut_earliest_bodies_then_reasoning_then_content() {
        let big = "b".repeat(MAX_CALL_TEXT_BYTES);
        let think = "t".repeat(MAX_CALL_TEXT_BYTES);
        // 10 次尝试，每次 256 KiB 的回复体与思考链：约 5 MiB
        let mut r = record((0..10).map(|_| attempt(&big, Some(&think))).collect());
        r.enforce_limit();
        assert!(r.json_len() <= MAX_CALL_RECORD_BYTES, "{}", r.json_len());
        assert!(r.truncated);
        // 回复体从最早的尝试起截短
        assert_eq!(r.attempts[0].response.body.as_deref(), Some(""));
        assert!(r.attempts[0].response.truncated);
        assert_eq!(
            r.attempts[0].response.body_bytes, MAX_CALL_TEXT_BYTES as u64,
            "原本的字节数不变"
        );
        // 全部回复体都截短后仍然超出：再截短思考链（同样从最早的起）
        assert!(r.attempts.iter().all(|a| a.response.truncated));
        let first = r.attempts[0].extracted.as_ref().unwrap();
        assert!(first.truncated && first.reasoning.as_deref() == Some(""));
        let last = r.attempts[9].extracted.as_ref().unwrap();
        assert!(!last.truncated && last.reasoning.as_ref().unwrap().len() == think.len());

        // 只需截短一部分：第一次的回复体，其余不变
        let mut r = record((0..8).map(|_| attempt(&big, None)).collect());
        r.enforce_limit();
        assert!(r.json_len() <= MAX_CALL_RECORD_BYTES);
        assert!(r.attempts[0].response.truncated);
        assert!(!r.attempts[1].response.truncated);
        assert!(!r.attempts[0].response.body.as_ref().unwrap().is_empty());

        // 回复体与思考链都截短后仍然超出：再截短正文；请求体不截短
        let content = "c".repeat(MAX_CALL_TEXT_BYTES);
        let mut r = record(
            (0..12)
                .map(|_| {
                    let mut a = attempt("", Some("t"));
                    a.request.body = "q".repeat(64 * 1024);
                    a.extracted.as_mut().unwrap().content = Some(content.clone());
                    a
                })
                .collect(),
        );
        r.enforce_limit();
        assert!(r.json_len() <= MAX_CALL_RECORD_BYTES, "{}", r.json_len());
        let first = r.attempts[0].extracted.as_ref().unwrap();
        assert!(first.truncated);
        assert_eq!(
            (first.reasoning.as_deref(), first.content.as_deref()),
            (Some(""), Some(""))
        );
        assert_eq!(
            r.attempts[11]
                .extracted
                .as_ref()
                .unwrap()
                .content
                .as_deref(),
            Some(content.as_str())
        );
        assert!(r.attempts.iter().all(|a| a.request.body.len() == 64 * 1024));

        // 请求体本身超出上限：截短其余的部分，记录可以略超
        let mut r = record(vec![attempt("b", Some("t"))]);
        r.attempts[0].request.body = "q".repeat(MAX_CALL_RECORD_BYTES);
        r.enforce_limit();
        assert!(r.json_len() > MAX_CALL_RECORD_BYTES);
        assert_eq!(r.attempts[0].request.body.len(), MAX_CALL_RECORD_BYTES);
        assert_eq!(r.attempts[0].response.body.as_deref(), Some(""));
        assert!(r.truncated);

        // 没有超出：不变
        let mut r = record(vec![attempt("{}", Some("ok"))]);
        let before = r.clone();
        r.enforce_limit();
        assert_eq!(r, before);
    }
}
