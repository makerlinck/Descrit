//! 远程标注的单项处理（区域定位与画面描述）：调用提供方、解析与对齐，得到写入所需的结果。不碰数据库：
//! 读取在批的开头（短的读事务），写入在每项一个写事务中（见 annotate）。

use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use descrit_domain::compile::{FactTable, Facts};
use descrit_domain::prompt::ResolvedPrompt;
use descrit_domain::prompt::desc::{
    self, DescriptionProblem, ParsedDescription, ReferenceCandidate, ReferenceOptions,
    ReferenceTerm,
};
use descrit_domain::{
    BaselineContent, BaselineItem, JsonMode, LinkDrops, LinkRefs, LlmReplyVerdict, LocalizableTerm,
    MergeOptions, NlLink, NlVerdict, QueryPlan, QueryTerm, ReferenceSize, RegionInfo,
    RegionOutcome, RegionQueryKind, SurfaceTerm, TermCategory, align_links, default_localizable,
    order_localizable_terms, plan_region_queries, process_region_reply, surface_links,
};

use crate::{
    CallLog, Cancel, ChatMessage, ChatReply, ChatRequest, Finish, LlmClient, LlmEndpoint,
    OutputSchema, Part, RegionClient, RegionEndpoint, RemoteError, RgbaImage, Role, SentImage,
    Usage,
};

/// 词条在参考中需要的信息（资源库词条从词表读出；不是资源库词条的 tagger 结果按 tagger 的分类）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TermFacts {
    pub category: TermCategory,
    pub localizable: bool,
    pub aliases: Vec<String>,
}

/// 本次 tagger 给出的一个词条（名称已解析）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct TaggerTerm {
    pub name: String,
    pub category: TermCategory,
    pub confidence: f64,
}

/// 一项的输入。
pub(crate) struct RemoteInputs<'a> {
    /// 按 EXIF 校正、按本任务各远程 run 的长边上限的最大值缩小的图像；适配器再按各提供方的上限缩小
    pub image: &'a Arc<RgbaImage>,
    /// 基准的参考尺寸（EXIF 校正后的原图尺寸）：条目的 bbox 以它为坐标
    pub size: ReferenceSize,
    pub base: &'a BaselineContent,
    /// 本次 tagger 的结果（没有 tagger 时为空）
    pub tagger: &'a [TaggerTerm],
    /// 基准 tags 与 tagger 结果中资源库词条的信息
    pub facts: &'a HashMap<String, TermFacts>,
}

impl RemoteInputs<'_> {
    /// 参考的候选：基准 tags（按基准中的顺序）在前，再是 tagger 新给出的；置信度取本次 tagger 的。
    fn candidates(&self) -> Vec<ReferenceCandidate> {
        let conf: HashMap<&str, f64> = self
            .tagger
            .iter()
            .map(|t| (t.name.as_str(), t.confidence))
            .collect();
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let base = self.base.tags.iter().map(|n| (n.as_str(), None));
        let tagged = self
            .tagger
            .iter()
            .map(|t| (t.name.as_str(), Some(t.category)));
        for (name, tagger_category) in base.chain(tagged) {
            if !seen.insert(name) {
                continue;
            }
            let (category, localizable) = match self.facts.get(name) {
                Some(f) => (f.category, f.localizable),
                None => {
                    let category = tagger_category.unwrap_or(TermCategory::Unknown);
                    (category, default_localizable(name, category, &[]))
                }
            };
            out.push(ReferenceCandidate {
                name: name.to_string(),
                category,
                localizable,
                confidence: conf.get(name).copied(),
            });
        }
        out
    }

    fn aliases(&self, name: &str) -> &[String] {
        self.facts.get(name).map_or(&[], |f| f.aliases.as_slice())
    }
}

/// 一步失败的类别（决定错误码、能否重试与熔断的计数）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum StepFailure {
    /// 连不上、超时、429、5xx（已经过传输重试）：可以重试，连续 5 项熔断
    Unavailable(String),
    /// 401、403、404：立即熔断
    Fatal(String),
    /// 输出无法解析或不合格（LLM 已追问修复一次）：可以重试，连续 10 项熔断
    Invalid(String),
    /// 模型拒绝回答，或提供方以其它 4xx 拒绝：不可重试，不计入熔断
    Refused(String),
    /// 取消或关闭服务：项保持 pending
    Cancelled,
}

impl StepFailure {
    pub fn message(&self) -> &str {
        match self {
            Self::Unavailable(m) | Self::Fatal(m) | Self::Invalid(m) | Self::Refused(m) => m,
            Self::Cancelled => "cancelled",
        }
    }
}

fn from_remote(e: RemoteError) -> StepFailure {
    match e {
        RemoteError::Unavailable { .. } => StepFailure::Unavailable(e.to_string()),
        RemoteError::Auth { .. } | RemoteError::NotFound { .. } => {
            StepFailure::Fatal(e.to_string())
        }
        RemoteError::Rejected { .. } => StepFailure::Refused(e.to_string()),
        RemoteError::BadResponse(_) | RemoteError::ProtocolUnsupported(_) => {
            StepFailure::Invalid(e.to_string())
        }
        RemoteError::Cancelled => StepFailure::Cancelled,
    }
}

/// 一次区域运行（每次任务执行开始时读取配置、凭据与 `/info`）。
#[derive(Clone, Debug)]
pub(crate) struct RegionRunCtx {
    pub endpoint: RegionEndpoint,
    pub info: RegionInfo,
    /// 提供方的长边上限与 `/info` 报告的较小者
    pub max_image_edge: u32,
    pub fixed: Vec<RegionQueryKind>,
    /// 已规范化
    pub custom: Vec<String>,
    pub localizable_terms: bool,
    pub max_boxes_per_query: u32,
    pub merge: MergeOptions,
    /// 词表的等价类与蕴含（开始执行时读取一次；不查可定位词条时为空）：可定位词条按等价类规划查询，
    /// 相关查询的关系按蕴含判定
    pub relations: Arc<FactTable>,
}

/// 区域运行的结果。
#[derive(Clone, Debug)]
pub(crate) struct RegionDone {
    pub provider_version: String,
    pub plan: QueryPlan,
    pub outcome: RegionOutcome,
    /// 没有查询时没有发出请求
    pub sent_image: Option<SentImage>,
    pub latency: Duration,
    pub attempts: u32,
}

/// 可定位词条（基准 tags 加本次 tagger 的结果）按查询的顺序，带上词表中的等价类与蕴含（资源库中没有的名称
/// 自成一类）。
fn localizable_terms(inputs: &RemoteInputs<'_>, relations: &FactTable) -> Vec<QueryTerm> {
    let terms: Vec<LocalizableTerm> = inputs
        .candidates()
        .into_iter()
        .filter(|c| c.localizable)
        .map(|c| LocalizableTerm {
            character: c.category == TermCategory::Character,
            name: c.name,
            confidence: c.confidence,
        })
        .collect();
    order_localizable_terms(&terms)
        .into_iter()
        .map(|name| match relations.term(&name) {
            Some(f) => QueryTerm {
                class: f.class.clone(),
                implies: f.implies.clone(),
                name,
            },
            None => QueryTerm::unknown(&name),
        })
        .collect()
}

/// 区域定位：没有查询时不发出请求（`log` 不变）；否则这次 `locate` 的每次尝试记入 `log`。
pub(crate) fn run_region(
    client: &dyn RegionClient,
    ctx: &RegionRunCtx,
    inputs: &RemoteInputs<'_>,
    log: &mut CallLog,
    cancel: &Cancel,
) -> Result<RegionDone, StepFailure> {
    let terms = if ctx.localizable_terms {
        localizable_terms(inputs, &ctx.relations)
    } else {
        Vec::new()
    };
    let plan = plan_region_queries(&ctx.fixed, &ctx.custom, &terms, ctx.info.max_queries);
    let provider_version = ctx.info.provider_version();
    let size = inputs.size;
    if plan.queries.is_empty() {
        let outcome = process_region_reply(
            &plan,
            &descrit_domain::RegionReply {
                model: ctx.info.model.clone(),
                revision: ctx.info.revision.clone(),
                results: Vec::new(),
                dropped_results: 0,
                invalid_boxes: 0,
            },
            size,
            &provider_version,
            &inputs.base.items,
            ctx.max_boxes_per_query,
            ctx.merge,
        );
        return Ok(RegionDone {
            provider_version,
            plan,
            outcome,
            sent_image: None,
            latency: Duration::ZERO,
            attempts: 0,
        });
    }
    let queries: Vec<_> = plan.queries.iter().map(|p| p.query.clone()).collect();
    let call = client
        .locate(
            &ctx.endpoint,
            inputs.image,
            ctx.max_image_edge,
            &queries,
            ctx.max_boxes_per_query,
            log,
            cancel,
        )
        .map_err(from_remote)?;
    let outcome = process_region_reply(
        &plan,
        &call.reply,
        size,
        &provider_version,
        &inputs.base.items,
        ctx.max_boxes_per_query,
        ctx.merge,
    );
    if outcome.all_failed() {
        return Err(StepFailure::Invalid(
            "every region query failed or returned no valid result".into(),
        ));
    }
    Ok(RegionDone {
        provider_version,
        plan,
        outcome,
        sent_image: Some(call.sent_image),
        latency: call.latency,
        attempts: call.attempts,
    })
}

/// 一次画面描述运行。
#[derive(Clone, Debug)]
pub(crate) struct DescriptionRunCtx {
    /// `<模型>@<revision 或 ->`
    pub provider_version: String,
    pub endpoint: LlmEndpoint,
    pub model: String,
    pub json_mode: JsonMode,
    pub max_output_tokens: u32,
    pub max_image_edge: u32,
    pub references: ReferenceOptions,
    pub regions: bool,
    /// 开始执行时解析出的提示词（system 消息为它的正文加上输出约定）
    pub prompt: ResolvedPrompt,
}

/// 画面描述的结果（门槛与是否自动填入在写入时按当时的设置与基准判断）。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct DescriptionDone {
    pub nl: String,
    /// 对齐的模型链接与表面补链，按 (start 升序, end 降序)；区间相对于 `nl`
    pub links: Vec<NlLink>,
    /// 模型给出的链接数（丢弃之前，不含表面补链）
    pub links_total: u32,
    pub dropped: LinkDrops,
    /// 作为参考发给模型的词条，按发送顺序
    pub reference_terms: Vec<String>,
    /// 显著参考词条（门槛的 coverage）
    pub salient_terms: Vec<String>,
    /// 解析为参考、基准或 tagger 词条的分歧：(词条名, 理由)
    pub disagreements: Vec<(String, String)>,
    pub verdict: NlVerdict,
    /// 追问修复时的原因
    pub repaired: Option<DescriptionProblem>,
    pub calls: u32,
    pub attempts: u32,
    pub usage: Option<Usage>,
    pub latency: Duration,
    pub sent_images: Vec<SentImage>,
}

/// 区域参考：基准 items 在前，本次区域结果在后。
fn region_items(base: &BaselineContent, region: Option<&RegionDone>) -> Vec<BaselineItem> {
    let mut items: Vec<BaselineItem> = base.items.clone();
    if let Some(r) = region {
        items.extend(r.outcome.entries.iter().map(|e| e.item.clone()));
    }
    items
}

/// 回复无效的原因在调用记录中的解析结论。
fn problem_verdict(problem: DescriptionProblem) -> LlmReplyVerdict {
    match problem {
        DescriptionProblem::Truncated => LlmReplyVerdict::Truncated,
        DescriptionProblem::NotJson => LlmReplyVerdict::NotJson,
        DescriptionProblem::NlMissing => LlmReplyVerdict::NlMissing,
        DescriptionProblem::TooLong => LlmReplyVerdict::TooLong,
        DescriptionProblem::NotEnglish => LlmReplyVerdict::NotEnglish,
    }
}

/// 一次回复是否可用；不可用时给出追问的原因。
fn check_reply(reply: &ChatReply) -> Result<(ParsedDescription, NlVerdict), DescriptionProblem> {
    if reply.finish == Finish::Truncated {
        return Err(DescriptionProblem::Truncated);
    }
    let parsed = desc::parse_description(&reply.content)?;
    let verdict = crate::nl::nl_language(&parsed.nl);
    if verdict == NlVerdict::NotEnglish {
        return Err(DescriptionProblem::NotEnglish);
    }
    Ok((parsed, verdict))
}

/// 画面描述：每次对话（含修复轮）的每次尝试记入 `log`，每个回复的解析结论在判断之后填入。
pub(crate) fn run_description(
    client: &dyn LlmClient,
    ctx: &DescriptionRunCtx,
    inputs: &RemoteInputs<'_>,
    region: Option<&RegionDone>,
    log: &mut CallLog,
    cancel: &Cancel,
) -> Result<DescriptionDone, StepFailure> {
    let candidates = inputs.candidates();
    let references = desc::select_reference_terms(&candidates, &ctx.references);
    let reference_terms: Vec<String> = references.iter().map(|c| c.name.clone()).collect();
    let salient_terms = desc::salient_terms(&references);
    let regions = if ctx.regions {
        desc::reference_regions(&region_items(inputs.base, region), inputs.size)
    } else {
        Vec::new()
    };

    let user_text = desc::user_text(
        &reference_terms
            .iter()
            .map(|n| ReferenceTerm::new(n))
            .collect::<Vec<_>>(),
        &regions.iter().map(|(r, _)| r.clone()).collect::<Vec<_>>(),
    );
    let mut messages = vec![
        ChatMessage {
            role: Role::System,
            parts: vec![Part::Text(ctx.prompt.system_message())],
        },
        ChatMessage {
            role: Role::User,
            parts: vec![
                Part::Image {
                    image: inputs.image.clone(),
                    max_edge: ctx.max_image_edge,
                },
                Part::Text(user_text),
            ],
        },
    ];
    let request = |messages: Vec<ChatMessage>| ChatRequest {
        model: ctx.model.clone(),
        json_mode: ctx.json_mode,
        schema: (ctx.json_mode == JsonMode::JsonSchema).then(|| OutputSchema {
            name: desc::SCHEMA_NAME.into(),
            schema: desc::output_schema(),
        }),
        max_output_tokens: ctx.max_output_tokens,
        messages,
    };

    let mut calls = 0u32;
    let mut attempts = 0u32;
    let mut sent_images = Vec::new();
    let mut repaired = None;
    let (reply, parsed, verdict) = loop {
        if repaired.is_some() {
            log.next_is_repair();
        }
        let reply = client
            .chat(&ctx.endpoint, &request(messages.clone()), log, cancel)
            .map_err(from_remote)?;
        calls += 1;
        attempts += reply.attempts;
        sent_images.extend(reply.sent_images.iter().copied());
        if reply.finish == Finish::Refused {
            log.set_verdict(LlmReplyVerdict::Refused);
            return Err(StepFailure::Refused(
                "the model refused to describe the image".into(),
            ));
        }
        let checked = check_reply(&reply);
        log.set_verdict(match &checked {
            Ok(_) => LlmReplyVerdict::Ok,
            Err(problem) => problem_verdict(*problem),
        });
        match checked {
            Ok((parsed, verdict)) => break (reply, parsed, verdict),
            Err(problem) if repaired.is_none() => {
                repaired = Some(problem);
                // 回复的文字为空（例如只有推理内容）时不带 assistant 消息：Anthropic 拒绝内容为空的消息
                if !reply.content.trim().is_empty() {
                    messages.push(ChatMessage {
                        role: Role::Assistant,
                        parts: vec![Part::Text(reply.content.clone())],
                    });
                }
                messages.push(ChatMessage {
                    role: Role::User,
                    parts: vec![Part::Text(desc::repair_instruction(problem))],
                });
            }
            Err(problem) => {
                return Err(StepFailure::Invalid(format!(
                    "the description is unusable after one repair ({})",
                    problem.as_str()
                )));
            }
        }
    };

    // 引用的解析：参考词条在前，再是基准 tags 与 tagger 的词条（名称与别名）；区域 R<n> → 条目 id
    let mut refs = LinkRefs::default();
    let mut known: Vec<&str> = reference_terms.iter().map(String::as_str).collect();
    known.extend(inputs.base.tags.iter().map(String::as_str));
    known.extend(inputs.tagger.iter().map(|t| t.name.as_str()));
    let mut seen = HashSet::new();
    known.retain(|n| seen.insert(*n));
    for name in &known {
        refs.add_term(name, inputs.aliases(name));
    }
    for (r, id) in &regions {
        refs.add_region(&r.id, id);
    }
    let mut aligned = align_links(&parsed.nl, &parsed.links, &refs);
    aligned.dropped.unaligned += parsed.malformed_links;

    // 表面补链：参考词条与基准 tags
    let mut surface_names: Vec<&str> = reference_terms.iter().map(String::as_str).collect();
    surface_names.extend(inputs.base.tags.iter().map(String::as_str));
    let mut seen = HashSet::new();
    surface_names.retain(|n| seen.insert(*n));
    let surface: Vec<SurfaceTerm> = surface_names
        .iter()
        .map(|n| SurfaceTerm {
            name: n.to_string(),
            aliases: inputs.aliases(n).to_vec(),
        })
        .collect();
    let links = surface_links(&parsed.nl, aligned.links, &surface);

    let mut disagreements: Vec<(String, String)> = Vec::new();
    for d in &parsed.disagreements {
        if let Some(name) = refs.term(&d.term)
            && !disagreements.iter().any(|(n, _)| n == name)
        {
            disagreements.push((name.to_string(), d.reason.clone()));
        }
    }

    Ok(DescriptionDone {
        nl: parsed.nl,
        links,
        links_total: parsed.links_total,
        dropped: aligned.dropped,
        reference_terms,
        salient_terms,
        disagreements,
        verdict,
        repaired,
        calls,
        attempts,
        usage: reply.usage,
        latency: reply.latency,
        sent_images,
    })
}

/// 熔断：按任务、按提供方计数（连续 5 项不可用，或一次鉴权失败 / 404；连续 10 项输出无效）。
///
/// 「连续」按该提供方各项完成的顺序：不可用使输出无效的计数清零，输出无效使不可用的计数清零，成功、
/// 拒绝等其它结果使两种计数都清零。被中止的项（取消、熔断）没有结果，不计入。
#[derive(Debug, Default)]
pub(crate) struct Breaker {
    unavailable: u32,
    invalid: u32,
    tripped: Option<StepFailure>,
}

pub(crate) const BREAKER_UNAVAILABLE: u32 = 5;
pub(crate) const BREAKER_INVALID: u32 = 10;

impl Breaker {
    /// 记一项的结果（按完成的顺序）；返回是否因此熔断。
    pub fn record(&mut self, result: Result<(), &StepFailure>) -> bool {
        if self.tripped.is_some() {
            return false;
        }
        match result {
            Err(StepFailure::Cancelled) => {}
            Err(StepFailure::Unavailable(m)) => {
                self.unavailable += 1;
                self.invalid = 0;
                if self.unavailable >= BREAKER_UNAVAILABLE {
                    self.tripped = Some(StepFailure::Unavailable(m.clone()));
                }
            }
            Err(StepFailure::Invalid(m)) => {
                self.invalid += 1;
                self.unavailable = 0;
                if self.invalid >= BREAKER_INVALID {
                    self.tripped = Some(StepFailure::Invalid(m.clone()));
                }
            }
            Err(StepFailure::Fatal(m)) => self.tripped = Some(StepFailure::Fatal(m.clone())),
            Ok(()) | Err(StepFailure::Refused(_)) => {
                self.unavailable = 0;
                self.invalid = 0;
            }
        }
        self.tripped.is_some()
    }

    pub fn tripped(&self) -> Option<&StepFailure> {
        self.tripped.as_ref()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::sync::atomic::AtomicBool;

    use descrit_domain::{
        LlmProtocol, RegionBox, RegionQuery, RegionReply, RegionResult, RegionStatus,
    };

    use super::*;
    use crate::testing_remote::{FakeOutcome, fake_attempts};
    use crate::{ModelListing, RegionCall};
    use descrit_domain::prompt::{PromptPurpose, PromptVersion};
    use descrit_domain::{CallAttemptKind, CallExtraction};

    /// 按顺序返回预设回复的假 LLM，记录收到的请求；每次对话记一次尝试（回复带提取的正文）。
    struct ScriptedLlm {
        replies: Mutex<Vec<Result<ChatReply, RemoteError>>>,
        requests: Mutex<Vec<ChatRequest>>,
    }

    impl ScriptedLlm {
        fn new(replies: Vec<Result<ChatReply, RemoteError>>) -> Self {
            Self {
                replies: Mutex::new(replies.into_iter().rev().collect()),
                requests: Mutex::new(Vec::new()),
            }
        }
    }

    impl LlmClient for ScriptedLlm {
        fn chat(
            &self,
            _ep: &LlmEndpoint,
            req: &ChatRequest,
            log: &mut CallLog,
            _cancel: &Cancel,
        ) -> Result<ChatReply, RemoteError> {
            self.requests.lock().unwrap().push(req.clone());
            let r = self
                .replies
                .lock()
                .unwrap()
                .pop()
                .expect("no more scripted replies");
            let outcome = match &r {
                Ok(reply) => FakeOutcome::Ok {
                    attempts: reply.attempts,
                    body: reply.content.clone(),
                    extracted: Some(CallExtraction::new(
                        Some(reply.content.clone()),
                        None,
                        None,
                        None,
                        LlmReplyVerdict::Ok,
                    )),
                },
                Err(e) => FakeOutcome::Err(e),
            };
            fake_attempts(
                log,
                false,
                "http://127.0.0.1:9/v1/chat/completions",
                "{}",
                &[],
                outcome,
            );
            r
        }

        fn list_models(
            &self,
            _ep: &LlmEndpoint,
            _cancel: &Cancel,
        ) -> Result<Vec<ModelListing>, RemoteError> {
            Ok(Vec::new())
        }

        fn encode_image(&self, _image: &RgbaImage, _max_edge: u32) -> Result<Vec<u8>, RemoteError> {
            Ok(Vec::new())
        }
    }

    /// 内置预设的正文。
    fn builtin_prompt() -> ResolvedPrompt {
        let v = PromptVersion::builtin(PromptPurpose::AcquireDescription);
        ResolvedPrompt {
            purpose: PromptPurpose::AcquireDescription,
            preset: PromptPurpose::AcquireDescription.builtin(),
            version: v.version,
            body: v.body,
            sha256: v.sha256,
        }
    }

    fn reply(content: &str, finish: Finish) -> Result<ChatReply, RemoteError> {
        Ok(ChatReply {
            content: content.into(),
            finish,
            usage: None,
            latency: Duration::from_millis(5),
            attempts: 1,
            sent_images: vec![SentImage {
                width: 8,
                height: 4,
                bytes: 100,
            }],
        })
    }

    struct FixedRegion(RegionReply, Mutex<Vec<Vec<RegionQuery>>>);

    impl RegionClient for FixedRegion {
        fn info(&self, _ep: &RegionEndpoint, _c: &Cancel) -> Result<RegionInfo, RemoteError> {
            unreachable!()
        }

        fn locate(
            &self,
            _ep: &RegionEndpoint,
            _image: &RgbaImage,
            _max_edge: u32,
            queries: &[RegionQuery],
            _max: u32,
            _log: &mut CallLog,
            _cancel: &Cancel,
        ) -> Result<RegionCall, RemoteError> {
            self.1.lock().unwrap().push(queries.to_vec());
            Ok(RegionCall {
                reply: self.0.clone(),
                sent_image: SentImage {
                    width: 8,
                    height: 4,
                    bytes: 10,
                },
                latency: Duration::from_millis(3),
                attempts: 1,
            })
        }

        fn encode_image(&self, _image: &RgbaImage, _max_edge: u32) -> Result<Vec<u8>, RemoteError> {
            Ok(Vec::new())
        }
    }

    fn image() -> Arc<RgbaImage> {
        Arc::new(RgbaImage {
            width: 1000,
            height: 500,
            pixels: vec![255; 1000 * 500 * 4],
        })
    }

    fn facts() -> HashMap<String, TermFacts> {
        let f = |category, localizable, aliases: &[&str]| TermFacts {
            category,
            localizable,
            aliases: aliases.iter().map(|a| a.to_string()).collect(),
        };
        HashMap::from([
            (
                "alice".to_string(),
                f(TermCategory::Character, true, &["alice_(x)"]),
            ),
            (
                "long_hair".to_string(),
                f(TermCategory::General, false, &[]),
            ),
            (
                "red_umbrella".to_string(),
                f(TermCategory::General, true, &["red_parasol"]),
            ),
            ("highres".to_string(), f(TermCategory::Meta, false, &[])),
        ])
    }

    fn base() -> BaselineContent {
        BaselineContent {
            tags: vec!["long_hair".into(), "highres".into(), "alice".into()],
            ..Default::default()
        }
    }

    fn llm_ctx(json_mode: JsonMode) -> DescriptionRunCtx {
        DescriptionRunCtx {
            provider_version: "qwen@-".into(),
            endpoint: LlmEndpoint {
                protocol: LlmProtocol::OpenAi,
                base_url: "http://127.0.0.1:9/v1".into(),
                secret: None,
                timeout: Duration::from_secs(10),
                limiter: None,
                retry: true,
            },
            model: "qwen".into(),
            json_mode,
            max_output_tokens: 1024,
            max_image_edge: 768,
            references: ReferenceOptions {
                character: true,
                localizable: true,
                other_general: true,
                max_terms: 48,
            },
            regions: true,
            prompt: builtin_prompt(),
        }
    }

    fn cancel() -> Cancel {
        Arc::new(AtomicBool::new(false))
    }

    const GOOD: &str = r#"{"nl": "Alice with long hair holds a red umbrella under the rain, standing on a wet street.",
        "links": [{"text": "Alice", "terms": ["alice"], "region": null},
                  {"text": "long hair", "terms": ["long_hair"], "region": null},
                  {"text": "a red umbrella", "terms": ["red_parasol"], "region": "R1"},
                  {"text": "a blue hat", "terms": ["hat"], "region": null}],
        "disagreements": [{"term": "highres", "reason": "the image is small"}, {"term": "unknown_thing", "reason": "x"}]}"#;

    #[test]
    fn description_links_references_and_disagreements() {
        let tagger = vec![TaggerTerm {
            name: "red_umbrella".into(),
            category: TermCategory::General,
            confidence: 0.9,
        }];
        let facts = facts();
        let base = BaselineContent {
            items: vec![BaselineItem {
                id: "it_u".into(),
                label: descrit_domain::ItemLabel::Object,
                text: "red umbrella".into(),
                content: None,
                bbox: [-100.0, -380.0, 205.0, -20.0],
                terms: vec!["red_umbrella".into()],
            }],
            ..base()
        };
        let img = image();
        let inputs = RemoteInputs {
            image: &img,
            size: ReferenceSize {
                width: img.width,
                height: img.height,
            },
            base: &base,
            tagger: &tagger,
            facts: &facts,
        };
        let llm = ScriptedLlm::new(vec![reply(GOOD, Finish::Stop)]);
        let mut log = CallLog::new();
        let done = run_description(
            &llm,
            &llm_ctx(JsonMode::JsonSchema),
            &inputs,
            None,
            &mut log,
            &cancel(),
        )
        .unwrap();
        assert_eq!(log.attempts.len(), 1);
        assert_eq!(log.attempts[0].kind, CallAttemptKind::Initial);
        assert_eq!(
            log.attempts[0].extracted.as_ref().unwrap().verdict,
            LlmReplyVerdict::Ok
        );
        assert_eq!(
            done.reference_terms,
            ["alice", "red_umbrella", "long_hair"],
            "meta 不作参考"
        );
        assert_eq!(done.salient_terms, ["alice", "red_umbrella"]);
        assert_eq!(done.links_total, 4);
        assert_eq!(
            done.dropped,
            LinkDrops {
                unaligned: 1,
                unresolved: 0,
                crossing: 0
            }
        );
        let units: Vec<u16> = done.nl.encode_utf16().collect();
        let shown: Vec<(String, Vec<String>, Option<String>)> = done
            .links
            .iter()
            .map(|l| {
                let span = &units[l.span[0] as usize..l.span[1] as usize];
                (
                    String::from_utf16(span).unwrap(),
                    l.terms.clone(),
                    l.item.clone(),
                )
            })
            .collect();
        let s = |v: &str| v.to_string();
        assert_eq!(
            shown,
            vec![
                (s("Alice"), vec![s("alice")], None),
                (s("long hair"), vec![s("long_hair")], None),
                (
                    s("a red umbrella"),
                    vec![s("red_umbrella")],
                    Some(s("it_u"))
                ),
            ]
        );
        assert_eq!(
            done.disagreements,
            vec![("highres".to_string(), "the image is small".to_string())]
        );
        assert_eq!(done.verdict, NlVerdict::English);
        assert_eq!((done.calls, done.repaired), (1, None));
        let req = &llm.requests.lock().unwrap()[0];
        assert!(req.schema.is_some());
        assert_eq!(req.messages.len(), 2);
        // system 消息：内置正文、一个换行与输出约定（与拆分之前的 desc.v1 逐字节相同）
        let Part::Text(system) = &req.messages[0].parts[0] else {
            panic!()
        };
        assert_eq!(*system, desc::system_message(desc::BUILTIN_BODY));
        // 用户预设的正文替换输出约定之前的部分
        let custom = ResolvedPrompt {
            body: "Describe the picture briefly.".into(),
            ..builtin_prompt()
        };
        let llm = ScriptedLlm::new(vec![reply(GOOD, Finish::Stop)]);
        let ctx = DescriptionRunCtx {
            prompt: custom,
            ..llm_ctx(JsonMode::JsonSchema)
        };
        run_description(&llm, &ctx, &inputs, None, &mut CallLog::new(), &cancel()).unwrap();
        let Part::Text(system) = &llm.requests.lock().unwrap()[0].messages[0].parts[0].clone()
        else {
            panic!()
        };
        assert_eq!(
            *system,
            format!("Describe the picture briefly.\n{}", desc::OUTPUT_CONTRACT)
        );
        let req = &llm.requests.lock().unwrap()[0];
        let Part::Text(text) = &req.messages[1].parts[1] else {
            panic!()
        };
        assert!(
            text.starts_with("References:\n{\"regions\":[{\"box\":[120,300,480,910]"),
            "{text}"
        );
    }

    #[test]
    fn one_repair_then_invalid() {
        let facts = facts();
        let base = base();
        let img = image();
        let inputs = RemoteInputs {
            image: &img,
            size: ReferenceSize {
                width: img.width,
                height: img.height,
            },
            base: &base,
            tagger: &[],
            facts: &facts,
        };
        // 截断 → 修复成功
        let llm = ScriptedLlm::new(vec![
            reply("{\"nl\": \"A gi", Finish::Truncated),
            reply(GOOD, Finish::Stop),
        ]);
        let mut log = CallLog::new();
        let done = run_description(
            &llm,
            &llm_ctx(JsonMode::None),
            &inputs,
            None,
            &mut log,
            &cancel(),
        )
        .unwrap();
        assert_eq!(
            (done.calls, done.repaired),
            (2, Some(DescriptionProblem::Truncated))
        );
        // 调用记录：第一次 initial（截断），修复轮 repair（可用）
        let shown: Vec<_> = log
            .attempts
            .iter()
            .map(|a| (a.kind, a.extracted.as_ref().unwrap().verdict))
            .collect();
        assert_eq!(
            shown,
            [
                (CallAttemptKind::Initial, LlmReplyVerdict::Truncated),
                (CallAttemptKind::Repair, LlmReplyVerdict::Ok)
            ]
        );
        let reqs = llm.requests.lock().unwrap();
        assert!(reqs[0].schema.is_none());
        let last = reqs[1].messages.last().unwrap();
        assert_eq!(last.role, Role::User);
        let Part::Text(t) = &last.parts[0] else {
            panic!()
        };
        assert!(t.contains("your reply was cut off; keep it shorter"));
        assert_eq!(reqs[1].messages[2].role, Role::Assistant);
        drop(reqs);

        // 非英文 → 追问 → 仍然无效
        let zh = r#"{"nl": "一个女孩撑着红色的伞站在雨中的街道上，头发很长，看着远方的城市。"}"#;
        let llm = ScriptedLlm::new(vec![
            reply(zh, Finish::Stop),
            reply("not json", Finish::Stop),
        ]);
        let mut log = CallLog::new();
        let err = run_description(
            &llm,
            &llm_ctx(JsonMode::JsonObject),
            &inputs,
            None,
            &mut log,
            &cancel(),
        )
        .unwrap_err();
        let verdicts: Vec<_> = log
            .attempts
            .iter()
            .map(|a| a.extracted.as_ref().unwrap().verdict)
            .collect();
        assert_eq!(
            verdicts,
            [LlmReplyVerdict::NotEnglish, LlmReplyVerdict::NotJson]
        );
        assert!(
            matches!(&err, StepFailure::Invalid(m) if m.contains("not_json")),
            "{err:?}"
        );
        let reqs = llm.requests.lock().unwrap();
        let Part::Text(t) = &reqs[1].messages.last().unwrap().parts[0] else {
            panic!()
        };
        assert!(t.contains("the description must be in English"));
        drop(reqs);

        // 回复的文字为空（只有推理内容）：修复轮不带 assistant 消息
        let llm = ScriptedLlm::new(vec![reply(" \n", Finish::Stop), reply(GOOD, Finish::Stop)]);
        let done = run_description(
            &llm,
            &llm_ctx(JsonMode::None),
            &inputs,
            None,
            &mut CallLog::new(),
            &cancel(),
        )
        .unwrap();
        assert_eq!(
            (done.calls, done.repaired),
            (2, Some(DescriptionProblem::NotJson))
        );
        let reqs = llm.requests.lock().unwrap();
        let roles: Vec<Role> = reqs[1].messages.iter().map(|m| m.role).collect();
        assert_eq!(roles, [Role::System, Role::User, Role::User]);
        drop(reqs);

        // 拒绝回答与传输错误
        let llm = ScriptedLlm::new(vec![reply("", Finish::Refused)]);
        let mut log = CallLog::new();
        assert!(matches!(
            run_description(
                &llm,
                &llm_ctx(JsonMode::None),
                &inputs,
                None,
                &mut log,
                &cancel()
            ),
            Err(StepFailure::Refused(_))
        ));
        assert_eq!(
            log.attempts[0].extracted.as_ref().unwrap().verdict,
            LlmReplyVerdict::Refused
        );
        for (e, want) in [
            (
                RemoteError::Auth {
                    status: 401,
                    message: "no".into(),
                },
                "fatal",
            ),
            (
                RemoteError::Unavailable {
                    kind: crate::UnavailableKind::Server,
                    status: Some(503),
                    message: "busy".into(),
                },
                "unavailable",
            ),
            (
                RemoteError::Rejected {
                    status: 413,
                    message: "big".into(),
                },
                "refused",
            ),
            (RemoteError::BadResponse("x".into()), "invalid"),
            (RemoteError::Cancelled, "cancelled"),
        ] {
            let llm = ScriptedLlm::new(vec![Err(e)]);
            let got = run_description(
                &llm,
                &llm_ctx(JsonMode::None),
                &inputs,
                None,
                &mut CallLog::new(),
                &cancel(),
            )
            .unwrap_err();
            let kind = match got {
                StepFailure::Fatal(_) => "fatal",
                StepFailure::Unavailable(_) => "unavailable",
                StepFailure::Refused(_) => "refused",
                StepFailure::Invalid(_) => "invalid",
                StepFailure::Cancelled => "cancelled",
            };
            assert_eq!(kind, want);
        }
    }

    #[test]
    fn region_queries_use_tagger_terms_and_feed_description() {
        let tagger = vec![
            TaggerTerm {
                name: "red_umbrella".into(),
                category: TermCategory::General,
                confidence: 0.9,
            },
            // 不是资源库词条：按 tagger 的分类与默认规则
            TaggerTerm {
                name: "school_bag".into(),
                category: TermCategory::General,
                confidence: 0.95,
            },
        ];
        let facts = facts();
        let base = base();
        let img = image();
        let inputs = RemoteInputs {
            image: &img,
            size: ReferenceSize {
                width: img.width,
                height: img.height,
            },
            base: &base,
            tagger: &tagger,
            facts: &facts,
        };
        let region = FixedRegion(
            RegionReply {
                model: "m".into(),
                revision: Some("r1".into()),
                results: vec![
                    RegionResult {
                        id: "q1".into(),
                        status: RegionStatus::Ok,
                        boxes: vec![RegionBox {
                            bbox: [0.12, 0.3, 0.48, 0.91],
                            score: None,
                            text: None,
                        }],
                        points: vec![],
                        message: None,
                    },
                    RegionResult {
                        id: "q2".into(),
                        status: RegionStatus::Empty,
                        boxes: vec![],
                        points: vec![],
                        message: None,
                    },
                ],
                dropped_results: 0,
                invalid_boxes: 0,
            },
            Mutex::new(Vec::new()),
        );
        let ctx = RegionRunCtx {
            endpoint: RegionEndpoint {
                base_url: "http://127.0.0.1:9".into(),
                secret: None,
                timeout: Duration::from_secs(5),
                limiter: None,
                retry: true,
            },
            info: RegionInfo {
                protocol: descrit_domain::REGION_PROTOCOL.into(),
                model: "m".into(),
                revision: Some("r1".into()),
                adapter: None,
                max_queries: 32,
                max_image_edge: None,
            },
            max_image_edge: 1280,
            fixed: vec![],
            custom: vec![],
            localizable_terms: true,
            max_boxes_per_query: 4,
            merge: MergeOptions::default(),
            relations: Default::default(),
        };
        let done = run_region(&region, &ctx, &inputs, &mut CallLog::new(), &cancel()).unwrap();
        let sent: Vec<String> = region.1.lock().unwrap()[0]
            .iter()
            .map(|q| q.text.clone())
            .collect();
        assert_eq!(
            sent,
            ["alice", "school bag", "red umbrella"],
            "角色在前，其余按置信度降序"
        );
        assert_eq!(done.provider_version, "m@r1");
        assert_eq!(done.outcome.entries.len(), 1);
        assert_eq!(
            done.outcome.not_located,
            ["school_bag"],
            "出错的查询不算未定位"
        );

        // 区域结果作为描述的参考 R1
        let llm = ScriptedLlm::new(vec![reply(GOOD, Finish::Stop)]);
        let d = run_description(
            &llm,
            &llm_ctx(JsonMode::None),
            &inputs,
            Some(&done),
            &mut CallLog::new(),
            &cancel(),
        )
        .unwrap();
        let id = &done.outcome.entries[0].item.id;
        assert!(d.links.iter().any(|l| l.item.as_ref() == Some(id)));

        // 全部查询出错：输出无效
        let mut bad = region.0.clone();
        for r in &mut bad.results {
            r.status = RegionStatus::Error;
        }
        let failing = FixedRegion(bad, Mutex::new(Vec::new()));
        assert!(matches!(
            run_region(&failing, &ctx, &inputs, &mut CallLog::new(), &cancel()),
            Err(StepFailure::Invalid(_))
        ));
        // 没有查询：不发请求
        let none = FixedRegion(region.0.clone(), Mutex::new(Vec::new()));
        let quiet = RegionRunCtx {
            localizable_terms: false,
            ..ctx
        };
        let d = run_region(&none, &quiet, &inputs, &mut CallLog::new(), &cancel()).unwrap();
        assert!(d.sent_image.is_none() && d.outcome.entries.is_empty());
        assert!(none.1.lock().unwrap().is_empty());
    }

    #[test]
    fn breaker_counts_consecutive_failures() {
        let un = StepFailure::Unavailable("x".into());
        let inv = StepFailure::Invalid("y".into());
        let mut b = Breaker::default();
        for _ in 0..4 {
            assert!(!b.record(Err(&un)));
        }
        assert!(!b.record(Ok(())), "成功清零");
        for _ in 0..4 {
            assert!(!b.record(Err(&un)));
        }
        assert!(
            !b.record(Err(&StepFailure::Refused("r".into()))),
            "拒绝不计入，并清零"
        );
        for _ in 0..4 {
            assert!(!b.record(Err(&un)));
        }
        assert!(!b.record(Err(&StepFailure::Cancelled)), "被中止的项不计入");
        assert!(b.record(Err(&un)));
        assert_eq!(b.tripped(), Some(&un));

        // U U I U U U：输出无效打断了不可用的连续计数
        let mut b = Breaker::default();
        for f in [&un, &un, &inv, &un, &un, &un] {
            assert!(!b.record(Err(f)));
        }
        assert!(b.tripped().is_none());
        // 反过来，不可用打断输出无效的连续计数
        let mut b = Breaker::default();
        for _ in 0..9 {
            assert!(!b.record(Err(&inv)));
        }
        assert!(!b.record(Err(&un)));
        assert!(!b.record(Err(&inv)));
        assert!(b.tripped().is_none());

        let mut b = Breaker::default();
        for _ in 0..9 {
            assert!(!b.record(Err(&inv)));
        }
        assert!(b.record(Err(&inv)));
        let mut b = Breaker::default();
        assert!(b.record(Err(&StepFailure::Fatal("auth".into()))));
        assert!(!b.record(Ok(())), "熔断之后不再变化");
        assert!(matches!(b.tripped(), Some(StepFailure::Fatal(_))));
    }
}
