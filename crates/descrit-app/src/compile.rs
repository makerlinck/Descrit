//! 编译任务、指纹与预览（plans/M3-datasets.md §3.4.4–§3.4.7）。
//!
//! 管线本身是 domain 的纯函数（`descrit_domain::compile`）；这里负责：读取冻结的修订与词表、计算输入指纹、查与
//! 写输出缓存、写产物与运行统计、按修补决定产物（§3.4.8），以及任务的逐项执行。
//!
//! **词条事实**：编译任务每次开始执行（首次与续跑：调度器取到任务时清掉上一次的）时读取一次词表，得到
//! [`RunState`]，之后整个执行期间不变。同一任务中途重启时，剩余的项按重启后读到的事实编译。

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use descrit_domain::compile::{
    self, Bindings, COMPILER_VERSION, CompileError, Compiled, FactFields, FactTable, Facts,
    OutputWarning, ProfileConfig, RunContext, Subject, TagOrder, TermFacts, Trace,
};
use descrit_domain::{
    AssetId, BaselineContent, BaselineDocument, CompiledItem, DatasetId, ErrorCode, ItemOutcome,
    ItemResult, JobError, JobId, JobItem, OutputStatus, PatchState, ReviewState, RunId, RunStatus,
    TargetId,
};
use serde_json::{Value, json};

use crate::issues::IssueChanges;
use crate::{
    App, AppError, AppResult, CacheEntry, OutputRecord, PatchRecord, RunRecord, Step, StepReport,
    Tx, canonical_json, sha256_hex,
};

/// 编译任务每步处理的快照条目数（一个事务）。
pub const STEP_ENTRIES: usize = 1000;

/// 一次编译执行（或一次预览）用的运行级上下文。
pub(crate) struct RunState {
    pub config: ProfileConfig,
    /// 只含配置声明的参数
    pub bindings: Bindings,
    /// `terms` 规则中的名称 → 等价类（运行级事实，进入指纹）
    pub rule_classes: BTreeMap<String, Option<String>>,
    /// tag_order 为 shuffle 时的种子；否则为 None（不进入指纹，避免无关的缓存失效）
    pub seed: Option<String>,
    pub facts: FactTable,
    /// 指纹中运行级的部分（规范 JSON，构造时算好）
    prefix: FingerprintPrefix,
    /// 配置会读到的词条事实字段（指纹中每个名称的事实只含这些，§8.1 第 19 条）
    fields: FactFields,
    /// 名称 → 它的词条事实（投影）的规范 JSON（用到时算一次；同一次执行中不变）
    fact_json: std::sync::Mutex<std::collections::HashMap<String, Arc<str>>>,
}

impl RunState {
    /// 读取词表与规则中名称的解析结果。指纹的 profile 部分是配置的语义投影的哈希（不是 config_hash：改规则名、
    /// 参数说明、未启用的规则只产生新版本，不使缓存与修补失效）。
    pub(crate) fn load(
        tx: &mut dyn Tx,
        config: ProfileConfig,
        bindings: &Bindings,
        seed: Option<String>,
    ) -> AppResult<Self> {
        let rows = tx.compile_vocabulary(config.render.target_vocabulary)?;
        let facts = FactTable::build(rows);
        let mut rule_classes = BTreeMap::new();
        for name in config.rule_term_names() {
            let term = match tx.term_by_name(&name)? {
                Some(t) => Some(t),
                None => tx.term_by_alias(&name)?,
            };
            let class = term.and_then(|t| facts.class_of(t.id).map(str::to_string));
            rule_classes.insert(name, class);
        }
        let seed = (config.render.tag_order == TagOrder::Shuffle).then(|| seed.unwrap_or_default());
        let bindings = compile::effective_bindings(&config, bindings);
        let projection = config.semantic_projection();
        let profile = sha256_hex(canonical_json(&projection).as_bytes());
        let prefix = FingerprintPrefix::new(
            &profile,
            &bindings,
            &rule_classes,
            seed.as_deref(),
            &projection["admission"],
        );
        Ok(Self {
            bindings,
            fields: FactFields::of(&config),
            config,
            rule_classes,
            seed,
            facts,
            prefix,
            fact_json: Default::default(),
        })
    }

    fn context(&self) -> RunContext<'_> {
        RunContext {
            config: &self.config,
            bindings: &self.bindings,
            rule_classes: &self.rule_classes,
            seed: self.seed.as_deref(),
        }
    }

    /// 输入指纹（§3.4.5，另加 `review` 与 `asset`，见 [`FingerprintInput`]）。`facts` 只含文档中出现的名称（不在
    /// 资源库中的名称为 null）。
    ///
    /// 与 [`fingerprint`] 得到同样的规范 JSON（测试核对），但运行级的部分与每个名称的事实只序列化一次：逐项按
    /// `serde_json::Value` 构造再规范化时，25 个名称的文档要约 130 µs，是编译任务每项开销的大头。
    pub(crate) fn fingerprint(&self, item: &CompileInput<'_>) -> String {
        // 准入未通过：管线只读准入的配置、审核状态与文档（分级、必需字段），不读词条事实、规则、绑定与种子；指纹也
        // 只含这些（联调发现：实体的固有属性变化时，被跳过的草稿的指纹也变了，§10）
        if compile::admit(&self.config.admission, item.review_state, item.content).is_err() {
            return self.prefix.admission_fingerprint(
                item.content_hash,
                compile::review_input(&self.config.admission, item.review_state),
            );
        }
        let names = compile::content_names(item.content);
        let mut cache = self.fact_json.lock().unwrap_or_else(|p| p.into_inner());
        let facts: Vec<(&str, Arc<str>)> = names
            .into_iter()
            .map(|n| {
                let json = match cache.get(n) {
                    Some(j) => j.clone(),
                    None => {
                        let j: Arc<str> = fact_json(&self.fields, self.facts.term(n)).into();
                        cache.insert(n.to_string(), j.clone());
                        j
                    }
                };
                (n, json)
            })
            .collect();
        drop(cache);
        self.prefix.fingerprint(
            self.seed.is_some().then_some(item.asset),
            item.content_hash,
            compile::review_input(&self.config.admission, item.review_state),
            facts.iter().map(|(n, j)| (*n, &**j)),
        )
    }

    /// 编译（纯函数）。
    pub(crate) fn compile(&self, item: &CompileInput<'_>) -> Result<Compiled, CompileError> {
        compile::compile(
            &self.context(),
            &Subject {
                asset_id: item.asset,
                review_state: item.review_state,
                content: item.content,
            },
            &self.facts,
        )
    }
}

/// 一个资源的编译输入：冻结的（或预览时当前的）审核状态与文档。
pub(crate) struct CompileInput<'a> {
    pub asset: &'a AssetId,
    pub review_state: ReviewState,
    pub content_hash: &'a str,
    pub content: &'a BaselineContent,
}

/// 指纹中除词条事实之外的成分。在计划 §3.4.5 的公式之外另有两项（编译读到它们，缺少时缓存会给出错误的结果）：
/// - `review`：编译读到的审核状态（[`compile::review_input`]），准入与 `unannotated` / `unreviewed` 警告取决于它；
/// - `asset`：shuffle 时的 asset_id（排序键含 asset_id），其它排序为 null，内容相同的资源共享缓存。
#[cfg(test)]
pub(crate) struct FingerprintInput<'a> {
    pub config_hash: &'a str,
    pub bindings: &'a Bindings,
    pub rule_classes: &'a BTreeMap<String, Option<String>>,
    pub review: &'a str,
    pub asset: Option<&'a AssetId>,
    pub content_hash: &'a str,
    pub seed: Option<&'a str>,
    /// 每个名称的事实中进入指纹的字段
    pub fields: FactFields,
}

/// 一个名称的词条事实（只含配置会读到的字段）的规范 JSON（不在资源库中为 null）。
fn fact_json(fields: &FactFields, f: Option<&TermFacts>) -> String {
    canonical_json(&fields.project(f))
}

fn json_string(s: &str) -> String {
    serde_json::to_string(s).expect("string serializes")
}

/// 指纹的规范 JSON 中运行级的部分。键按规范 JSON 的字节序排列：asset、bindings、compiler、content、facts、
/// profile、review、run_facts、seed。
struct FingerprintPrefix {
    bindings: String,
    compiler: String,
    profile: String,
    run_facts: String,
    seed: String,
    /// 准入的配置（规范 JSON）：准入未通过的资源的指纹只含它
    admission: String,
}

impl FingerprintPrefix {
    fn new(
        config_hash: &str,
        bindings: &Bindings,
        rule_classes: &BTreeMap<String, Option<String>>,
        seed: Option<&str>,
        admission: &Value,
    ) -> Self {
        Self {
            bindings: canonical_json(&json!(bindings)),
            compiler: json_string(COMPILER_VERSION),
            profile: json_string(config_hash),
            run_facts: canonical_json(&json!({"terms": rule_classes})),
            seed: seed.map_or_else(|| "null".to_string(), json_string),
            admission: canonical_json(admission),
        }
    }

    /// 准入未通过的资源的指纹：`sha256(canonical_json({admission, compiler, content, review, skipped: "admission"}))`。
    /// 键集合与一般的指纹不同，两种指纹不会相同；准入的配置相同的 profile 之间共享（结果只是跳过原因）。
    fn admission_fingerprint(&self, content_hash: &str, review: &str) -> String {
        let body = format!(
            "{{\"admission\":{},\"compiler\":{},\"content\":{},\"review\":{},\"skipped\":\"admission\"}}",
            self.admission,
            self.compiler,
            json_string(content_hash),
            json_string(review)
        );
        sha256_hex(body.as_bytes())
    }

    /// `facts` 按名称升序（`content_names` 的顺序，即规范 JSON 的键序），值为规范 JSON。
    fn fingerprint<'a>(
        &self,
        asset: Option<&AssetId>,
        content_hash: &str,
        review: &str,
        facts: impl IntoIterator<Item = (&'a str, &'a str)>,
    ) -> String {
        let mut out = String::with_capacity(1024);
        out.push_str("{\"asset\":");
        match asset {
            Some(a) => out.push_str(&json_string(a.as_str())),
            None => out.push_str("null"),
        }
        out.push_str(",\"bindings\":");
        out.push_str(&self.bindings);
        out.push_str(",\"compiler\":");
        out.push_str(&self.compiler);
        out.push_str(",\"content\":");
        out.push_str(&json_string(content_hash));
        out.push_str(",\"facts\":{");
        for (i, (name, json)) in facts.into_iter().enumerate() {
            if i > 0 {
                out.push(',');
            }
            out.push_str(&json_string(name));
            out.push(':');
            out.push_str(json);
        }
        out.push_str("},\"profile\":");
        out.push_str(&self.profile);
        out.push_str(",\"review\":");
        out.push_str(&json_string(review));
        out.push_str(",\"run_facts\":");
        out.push_str(&self.run_facts);
        out.push_str(",\"seed\":");
        out.push_str(&self.seed);
        out.push('}');
        sha256_hex(out.as_bytes())
    }
}

/// 输入指纹的定义（测试向量见 `tests`）：`sha256(canonical_json({compiler, profile, bindings, run_facts, review,
/// asset, content, facts, seed}))`。编译用的是得到同样结果、更快的 [`RunState::fingerprint`]。
#[cfg(test)]
pub(crate) fn fingerprint<'a>(
    input: &FingerprintInput<'_>,
    facts: impl IntoIterator<Item = (&'a str, Option<&'a TermFacts>)>,
) -> String {
    let facts: serde_json::Map<String, Value> = facts
        .into_iter()
        .map(|(n, f)| (n.to_string(), input.fields.project(f)))
        .collect();
    let input = json!({
        "compiler": COMPILER_VERSION,
        "profile": input.config_hash,
        // config_hash 在这里是配置的语义投影的哈希
        "bindings": input.bindings,
        "run_facts": {"terms": input.rule_classes},
        "review": input.review,
        "asset": input.asset.map(AssetId::as_str),
        "content": input.content_hash,
        "facts": facts,
        "seed": input.seed,
    });
    sha256_hex(canonical_json(&input).as_bytes())
}

/// 规范化配置：解析、补全默认值，返回配置、规范 JSON 与 config_hash。
pub(crate) fn normalize_config(v: &Value) -> AppResult<(ProfileConfig, String, String)> {
    let config = ProfileConfig::parse(v)?;
    let json = canonical_json(&config.to_value());
    let hash = sha256_hex(json.as_bytes());
    Ok((config, json, hash))
}

/// 存储的配置（已经过校验）。
pub(crate) fn stored_config(json: &str) -> AppResult<ProfileConfig> {
    let v: Value = serde_json::from_str(json)
        .map_err(|e| AppError::Internal(format!("stored profile config: {e}")))?;
    ProfileConfig::parse(&v).map_err(|e| AppError::Internal(format!("stored profile config: {e}")))
}

/// 读取一个文档的内容。
pub(crate) fn load_document(tx: &mut dyn Tx, hash: &str) -> AppResult<BaselineContent> {
    let body = tx
        .blob(hash)?
        .ok_or_else(|| AppError::Internal(format!("baseline blob {hash} is missing")))?;
    let doc: BaselineDocument = serde_json::from_str(&body)
        .map_err(|e| AppError::Internal(format!("invalid baseline blob {hash}: {e}")))?;
    Ok(doc.content())
}

/// 编译一个资源（查缓存，未命中或强制时编译并写入缓存）。返回缓存行与是否命中。
pub(crate) fn compile_cached(
    tx: &mut dyn Tx,
    state: &RunState,
    item: &CompileInput<'_>,
    force: bool,
    now: descrit_domain::Timestamp,
) -> AppResult<Result<(CacheEntry, Trace, bool), CompileError>> {
    let fp = state.fingerprint(item);
    if !force && let Some(hit) = tx.cache_entry(&fp)? {
        let trace: Trace = serde_json::from_str(&hit.trace_json)
            .map_err(|e| AppError::Internal(format!("cached trace {fp}: {e}")))?;
        return Ok(Ok((hit, trace, true)));
    }
    let compiled = match state.compile(item) {
        Ok(c) => c,
        Err(e) => return Ok(Err(e)),
    };
    let entry = CacheEntry {
        fingerprint: fp,
        skip_reason: compiled.trace.skip,
        text: compiled.text,
        trace_json: serde_json::to_string(&compiled.trace).expect("trace serializes"),
        warnings: OutputWarning::to_bits(&compiled.trace.warnings),
        created_at: now,
    };
    tx.put_cache_entry(&entry)?;
    Ok(Ok((entry, compiled.trace, false)))
}

/// 修补对产物的作用（§3.4.8）：有修补且指纹等于 base_fingerprint → patched（修补文本）；不同 → 编译结果、stale。
/// 资源被跳过时不涉及修补。
pub(crate) fn apply_patch(output: &mut OutputRecord, patch: Option<&PatchRecord>) {
    if output.status == OutputStatus::Skipped {
        output.patch = PatchState::None;
        output.patch_hash = None;
        return;
    }
    match patch {
        Some(p) if p.base_fingerprint == output.fingerprint => {
            output.status = OutputStatus::Patched;
            output.patch = PatchState::Applied;
            output.patch_hash = Some(p.content_hash.clone());
        }
        Some(_) => {
            output.status = OutputStatus::Ok;
            output.patch = PatchState::Stale;
            output.patch_hash = None;
        }
        None => {
            output.status = OutputStatus::Ok;
            output.patch = PatchState::None;
            output.patch_hash = None;
        }
    }
}

/// 重新判断修补的 stale（patch_stale 的条件）：该目标对该资源最近一次的运行中，指纹不等于 base_fingerprint，或者
/// 那次运行所属的构建早于修补的基线构建。改变时写回，返回是否改变。
pub(crate) fn refresh_stale(tx: &mut dyn Tx, target: TargetId, asset: &AssetId) -> AppResult<bool> {
    let Some(mut p) = tx.patch(target, asset)? else {
        return Ok(false);
    };
    // 最近一次的运行中指纹不等于基线，或者它所属的构建早于修补的基线构建（基线构建被删除，修补不会再应用到任何
    // 现有的运行，契约 8ceaadc）
    let stale = tx
        .latest_output(target, asset)?
        .is_some_and(|l| l.fingerprint != p.base_fingerprint || l.build_seq < p.base_seq);
    if stale == p.stale {
        return Ok(false);
    }
    p.stale = stale;
    tx.put_patch(&p)?;
    Ok(true)
}

/// 编译任务的一步中、跨项共享的上下文。
struct StepCtx {
    run: RunRecord,
    dataset: DatasetId,
    /// 运行所属构建的 seq：修补只应用于不早于其基线运行所属构建的运行
    build_seq: u64,
    state: Arc<RunState>,
}

impl App {
    /// 当前任务执行用的运行上下文：没有时读取（任务每次开始执行时由 `claim_next` 清掉上一次的）。
    fn run_state(&self, tx: &mut dyn Tx, run: &RunRecord, job: JobId) -> AppResult<Arc<RunState>> {
        if let Some(s) = self.compile_runs.lock().expect("compile runs").get(&job) {
            return Ok(s.clone());
        }
        let version = tx
            .profile_version(run.profile, run.profile_version)?
            .ok_or_else(|| {
                AppError::Internal(format!(
                    "profile {} version {} of run {} is missing",
                    run.profile, run.profile_version, run.id
                ))
            })?;
        let config = stored_config(&version.config_json)?;
        let state = Arc::new(RunState::load(
            tx,
            config,
            &run.bindings,
            run.resolved_seed.clone(),
        )?);
        self.compile_runs
            .lock()
            .expect("compile runs")
            .insert(job, state.clone());
        Ok(state)
    }

    /// 任务开始执行（或结束）时清掉上一次执行的运行上下文。
    pub(crate) fn forget_run_state(&self, job: JobId) {
        self.compile_runs.lock().expect("compile runs").remove(&job);
    }

    /// 编译任务的任务项：每个快照条目一项（key 为 asset_id，label 为资源标题，已清除的为空串）。
    pub(crate) fn plan_compile_items(&self, run_id: RunId) -> AppResult<Vec<JobItem>> {
        let mut tx = self.ports.store.begin()?;
        let run = tx
            .run(run_id)?
            .ok_or_else(|| AppError::NotFound(format!("run {run_id}")))?;
        // 键为快照内的位置（seq 从 0 起连续，与 snapshot_titles 的顺序相同）：比 asset_id 短得多，10 万项的任务
        // 项表与它的索引因此小一半以上（plans/M3-datasets.md B11 ⑧）；资源记在任务项的 asset_id 上
        Ok(tx
            .snapshot_titles(run.snapshot)?
            .into_iter()
            .enumerate()
            .map(|(seq, (_, title))| JobItem {
                key: seq.to_string(),
                label: title,
            })
            .collect())
    }

    /// 编译任务的一步：至多 `STEP_ENTRIES` 个快照条目，与任务项结果、产物、缓存、修补、运行统计与问题在同一个
    /// 事务中写入（续跑与重试不重复）。
    pub(crate) fn compile_job_step(&self, job_id: JobId, run_id: RunId) -> AppResult<Step> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        let mut run = tx.run(run_id)?.ok_or_else(|| {
            AppError::Internal(format!("run {run_id} of job {job_id} is missing"))
        })?;
        let build = tx
            .build(run.build)?
            .ok_or_else(|| AppError::Internal(format!("build {} is missing", run.build)))?;
        let state = self.run_state(tx.as_mut(), &run, job_id)?;
        if run.status != RunStatus::Running {
            run.status = RunStatus::Running;
            run.finished_at = None;
        }
        let items = tx.next_pending_items(job_id, STEP_ENTRIES)?;
        let mut ctx = StepCtx {
            dataset: build.dataset,
            build_seq: build.seq,
            run,
            state,
        };
        let mut issue_changes = IssueChanges::default();
        for item in &items {
            let result = self.compile_item(tx.as_mut(), &mut ctx, item, &mut issue_changes, now)?;
            tx.set_item_result(job_id, &item.key, &result)?;
            job.record(&result);
        }
        tx.update_run(&ctx.run)?;
        let issues = self.sync_issues(tx.as_mut(), &issue_changes)?;
        tx.update_job(&job)?;
        tx.commit()?;
        Ok(Step::Continue(StepReport {
            builds: vec![(ctx.dataset, build.id)],
            issues_changed: issues.changed,
            ..StepReport::default()
        }))
    }

    fn compile_item(
        &self,
        tx: &mut dyn Tx,
        ctx: &mut StepCtx,
        item: &JobItem,
        issues: &mut IssueChanges,
        now: descrit_domain::Timestamp,
    ) -> AppResult<ItemResult> {
        let seq: u64 = item
            .key
            .parse()
            .map_err(|_| AppError::Internal(format!("invalid compile item key {}", item.key)))?;
        let entry = tx
            .snapshot_entry_at(ctx.run.snapshot, seq)?
            .ok_or_else(|| {
                AppError::Internal(format!(
                    "entry {seq} is not in the snapshot of run {}",
                    ctx.run.id
                ))
            })?;
        let asset = entry.asset_id.clone();
        let content = load_document(tx, &entry.content_hash)?;
        let compiled = compile_cached(
            tx,
            &ctx.state,
            &CompileInput {
                asset: &asset,
                review_state: entry.review_state,
                content_hash: &entry.content_hash,
                content: &content,
            },
            ctx.run.force,
            now,
        )?;
        ctx.run.stats.processed += 1;
        let (cache, _trace, hit) = match compiled {
            Ok(c) => c,
            Err(e) => {
                // C1 断言失败：实现错误，该项失败（internal，不可重试），不写产物
                ctx.run.stats.failed += 1;
                tracing::error!(%asset, run = %ctx.run.id, error = %e, "compile check failed");
                return Ok(ItemResult::Failed(JobError::new(
                    ErrorCode::Internal,
                    e.to_string(),
                )));
            }
        };
        let mut output = OutputRecord {
            run: ctx.run.id,
            seq: entry.seq,
            fingerprint: cache.fingerprint.clone(),
            status: if cache.skip_reason.is_some() {
                OutputStatus::Skipped
            } else {
                OutputStatus::Ok
            },
            skip_reason: cache.skip_reason,
            warnings: if cache.skip_reason.is_some() {
                0
            } else {
                cache.warnings
            },
            patch: PatchState::None,
            patch_hash: None,
            cache_hit: hit,
        };
        // 修补只应用于所属构建不早于其基线运行所属构建的运行（之后才补编译或重试的较早构建不应用，§8.1 第 20 条）
        let patch = if output.status == OutputStatus::Skipped {
            None
        } else {
            tx.patch(ctx.run.target, &asset)?
                .filter(|p| p.base_seq <= ctx.build_seq)
        };
        apply_patch(&mut output, patch.as_ref());
        if let Some(old) = tx.output(ctx.run.id, &asset)? {
            ctx.run.stats.tally(&old.tally(), -1);
            ctx.run.stats.processed -= 1;
        }
        tx.put_output(&output)?;
        ctx.run.stats.tally(&output.tally(), 1);
        if patch.is_some() {
            refresh_stale(tx, ctx.run.target, &asset)?;
            issues.patches.insert((ctx.run.target, asset.clone()));
        }
        Ok(ItemResult::Done {
            outcome: ItemOutcome::Compiled(CompiledItem {
                status: output.status,
                cache_hit: hit,
                patch_stale: output.patch == PatchState::Stale,
            }),
            asset_id: None,
        })
    }
}

/// 预览的请求（契约 `DatasetPreviewRequest`）。
#[derive(Clone, Debug)]
pub enum PreviewSource {
    Target(TargetId),
    /// 尚未保存的配置（JSON）与绑定
    Profile {
        config: Value,
        bindings: Bindings,
    },
}

#[derive(Clone, Debug)]
pub struct PreviewRequest {
    pub source: PreviewSource,
    pub sample_size: Option<u32>,
    pub seed: Option<String>,
    pub asset_ids: Option<Vec<AssetId>>,
}

/// 一个样本（契约 `PreviewSample`）。
#[derive(Clone, Debug)]
pub struct PreviewSample {
    pub asset_id: AssetId,
    pub title: String,
    pub trace: compile::CompileTrace,
}

/// 预览结果（契约 `DatasetPreview`）。
#[derive(Clone, Debug)]
pub struct Preview {
    pub seed: String,
    pub sample_size: u32,
    pub candidates: u64,
    pub profile_version: Option<u32>,
    pub samples: Vec<PreviewSample>,
    pub skipped: descrit_domain::SkipCounts,
    pub warnings: descrit_domain::WarningCounts,
}

impl App {
    /// 预览（契约 `previewDataset`，同步，不建构建）：从当前 active 成员中按 `sha256(seed ‖ asset_id)` 的十六进制
    /// 升序取前 sample_size 个，用当前修订编译；结果写入输出缓存。
    pub fn preview_dataset(&self, dataset: DatasetId, req: PreviewRequest) -> AppResult<Preview> {
        let sample_size = req
            .sample_size
            .unwrap_or(descrit_domain::PREVIEW_DEFAULT_SAMPLES);
        if !(1..=descrit_domain::PREVIEW_MAX_SAMPLES).contains(&sample_size) {
            return Err(AppError::Invalid(format!(
                "sample_size must be 1..={}",
                descrit_domain::PREVIEW_MAX_SAMPLES
            )));
        }
        let seed = req.seed.unwrap_or_else(|| dataset.to_string());
        let n = seed.chars().count();
        if n == 0 || n > descrit_domain::PREVIEW_SEED_MAX_CHARS {
            return Err(AppError::Invalid(format!(
                "seed must be 1..={} characters",
                descrit_domain::PREVIEW_SEED_MAX_CHARS
            )));
        }
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        tx.dataset(dataset)?
            .ok_or_else(|| AppError::NotFound(format!("dataset {dataset}")))?;
        let (config, bindings, version) = match req.source {
            PreviewSource::Target(id) => {
                let target = tx
                    .target(id)?
                    .ok_or_else(|| AppError::NotFound(format!("target {id}")))?;
                if target.dataset != dataset {
                    return Err(AppError::Invalid(format!(
                        "target {id} belongs to another dataset"
                    )));
                }
                let (version, record) = crate::datasets::resolve_version(tx.as_mut(), &target)?;
                let config = stored_config(&record.config_json)?;
                (config, target.bindings, Some(version))
            }
            PreviewSource::Profile { config, bindings } => {
                let (config, _json, _hash) = normalize_config(&config)?;
                compile::validate_bindings(&config, &bindings)?;
                (config, bindings, None)
            }
        };
        let problems = crate::datasets::problems(tx.as_mut(), &config, &bindings)?;
        if !problems.is_empty() {
            return Err(AppError::ConflictWith {
                message: "the target has problems".into(),
                details: crate::ConflictDetails::Problems {
                    target: None,
                    problems,
                },
            });
        }
        let shuffle_seed = config
            .render
            .shuffle_seed
            .clone()
            .unwrap_or_else(|| seed.clone());
        let state = RunState::load(tx.as_mut(), config, &bindings, Some(shuffle_seed))?;
        let mut members = tx.dataset_active_members(dataset)?;
        if let Some(only) = &req.asset_ids {
            let only: BTreeSet<&AssetId> = only.iter().collect();
            members.retain(|a| only.contains(a));
        }
        let candidates = members.len() as u64;
        let mut keyed: Vec<([u8; 32], AssetId)> = members
            .into_iter()
            .map(|a| (descrit_domain::sample_key(&seed, &a), a))
            .collect();
        let k = (sample_size as usize).min(keyed.len());
        if k < keyed.len() {
            keyed.select_nth_unstable(k);
            keyed.truncate(k);
        }
        keyed.sort();
        let ids: Vec<AssetId> = keyed.into_iter().map(|(_, a)| a).collect();
        let titles: std::collections::HashMap<AssetId, String> =
            tx.active_asset_titles(&ids)?.into_iter().collect();
        let mut out = Preview {
            seed,
            sample_size,
            candidates,
            profile_version: version,
            samples: Vec::with_capacity(ids.len()),
            skipped: Default::default(),
            warnings: Default::default(),
        };
        for id in ids {
            let b = tx
                .baseline(&id)?
                .ok_or_else(|| AppError::Internal(format!("{id} has no baseline row")))?;
            let content = load_document(tx.as_mut(), &b.content_hash)?;
            let (cache, trace, _) = match compile_cached(
                tx.as_mut(),
                &state,
                &CompileInput {
                    asset: &id,
                    review_state: b.review_state,
                    content_hash: &b.content_hash,
                    content: &content,
                },
                false,
                now,
            )? {
                Ok(c) => c,
                Err(e) => return Err(AppError::Internal(e.to_string())),
            };
            match cache.skip_reason {
                Some(r) => *out.skipped.slot(r) += 1,
                None => {
                    for w in &trace.warnings {
                        *out.warnings.slot(*w) += 1;
                    }
                }
            }
            out.samples.push(PreviewSample {
                title: titles.get(&id).cloned().unwrap_or_default(),
                trace: trace.expand(
                    &content,
                    b.revision,
                    b.review_state,
                    &state.config,
                    cache.text,
                ),
                asset_id: id,
            });
        }
        tx.commit()?;
        Ok(out)
    }
}

/// 编译运行使用的种子：tag_order 为 shuffle 时为配置的 shuffle_seed，为 null 时取 `default`（构建为 target_id，
/// 预览为预览的 seed）；否则为 None。
pub(crate) fn resolved_seed(
    config: &ProfileConfig,
    generate: impl FnOnce() -> String,
) -> Option<String> {
    (config.render.tag_order == TagOrder::Shuffle)
        .then(|| config.render.shuffle_seed.clone().unwrap_or_else(generate))
}

#[cfg(test)]
mod tests {
    use super::*;
    use descrit_domain::TermCategory;

    /// 指纹的测试向量：输入是固定的，期望值由 Python 独立计算（`json.dumps(..., sort_keys=True,
    /// separators=(",", ":"), ensure_ascii=False)` 的 UTF-8 字节的 sha256）。
    #[test]
    fn fingerprint_vector() {
        let facts = TermFacts {
            category: TermCategory::General,
            verbatim: false,
            class: "t:1".into(),
            implies: vec!["g:01ARZ3NDEKTSV4RRFFQ69G5FAV".into()],
            identity_of: None,
            intrinsic_of: Vec::new(),
            replaced_by: None,
            vocabulary_name: None,
            output_category: TermCategory::General,
            output_verbatim: false,
        };
        let bindings = Bindings::from([("trigger".to_string(), "alice_v1".to_string())]);
        let rules = BTreeMap::from([
            ("long_hair".to_string(), Some("t:2".to_string())),
            ("nope".to_string(), None),
        ]);
        let (c, d) = ("c".repeat(64), "d".repeat(64));
        let asset = AssetId::parse(&"ab".repeat(32)).unwrap();
        let base = FingerprintInput {
            config_hash: &c,
            bindings: &bindings,
            rule_classes: &rules,
            review: "reviewed",
            asset: None,
            content_hash: &d,
            seed: None,
            fields: ALL_FIELDS,
        };
        let fp_of = |input: &FingerprintInput<'_>, f: &TermFacts| {
            fingerprint(input, [("1girl", Some(f)), ("雨", None)])
        };
        let fp = fp_of(&base, &facts);
        assert_eq!(fp, FINGERPRINT_VECTOR);
        let shuffled = FingerprintInput {
            review: "unreviewed",
            asset: Some(&asset),
            seed: Some("s1"),
            ..base
        };
        assert_eq!(fp_of(&shuffled, &facts), FINGERPRINT_SHUFFLE_VECTOR);
        // 任一成分改变都改变指纹
        let other_asset = AssetId::parse(&"cd".repeat(32)).unwrap();
        let (e, f64_) = ("e".repeat(64), "f".repeat(64));
        let mut b2 = bindings.clone();
        b2.insert("trigger".into(), "bob".into());
        let mut r2 = rules.clone();
        r2.insert("nope".into(), Some("t:9".into()));
        let mut facts2 = facts.clone();
        facts2
            .intrinsic_of
            .push(descrit_domain::EntityId(ulid::Ulid(1)));
        let mut variants = vec![
            fp_of(&shuffled, &facts),
            fp_of(
                &FingerprintInput {
                    asset: Some(&other_asset),
                    ..shuffled
                },
                &facts,
            ),
            fp_of(
                &FingerprintInput {
                    seed: Some("s2"),
                    ..shuffled
                },
                &facts,
            ),
            fp_of(
                &FingerprintInput {
                    content_hash: &e,
                    ..base
                },
                &facts,
            ),
            fp_of(
                &FingerprintInput {
                    config_hash: &f64_,
                    ..base
                },
                &facts,
            ),
            fp_of(
                &FingerprintInput {
                    bindings: &b2,
                    ..base
                },
                &facts,
            ),
            fp_of(
                &FingerprintInput {
                    rule_classes: &r2,
                    ..base
                },
                &facts,
            ),
            fp_of(
                &FingerprintInput {
                    review: "unreviewed",
                    ..base
                },
                &facts,
            ),
            fp_of(
                &FingerprintInput {
                    review: "excluded",
                    ..base
                },
                &facts,
            ),
            fp_of(&base, &facts2),
        ];
        variants.push(fp.clone());
        let unique: BTreeSet<&String> = variants.iter().collect();
        assert_eq!(unique.len(), variants.len());
    }

    /// 审核状态只以编译读到的形式进入指纹：verified 与 sampled 相同；不在 `review_states` 中的都相同。
    #[test]
    fn review_input_classes() {
        use compile::review_input;
        let config = compile::profile_presets()[0].config.clone();
        let a = &config.admission;
        assert_eq!(
            a.review_states,
            [ReviewState::Sampled, ReviewState::Verified]
        );
        assert_eq!(
            review_input(a, ReviewState::Verified),
            review_input(a, ReviewState::Sampled)
        );
        assert_eq!(review_input(a, ReviewState::Draft), "excluded");
        assert_eq!(review_input(a, ReviewState::Empty), "excluded");
        let mut all = a.clone();
        all.review_states = ReviewState::ALL.to_vec();
        let classes: BTreeSet<&str> = ReviewState::ALL
            .iter()
            .map(|s| review_input(&all, *s))
            .collect();
        assert_eq!(
            classes,
            BTreeSet::from(["reviewed", "unannotated", "unreviewed"])
        );
    }

    /// 运行用的快速实现与定义得到同样的指纹（含 shuffle、不在资源库中的名称、需要转义的名称与绑定）。
    #[test]
    fn fast_fingerprint_matches_the_definition() {
        let facts = TermFacts {
            category: TermCategory::Character,
            verbatim: true,
            class: "g:01ARZ3NDEKTSV4RRFFQ69G5FAV".into(),
            implies: vec!["t:2".into(), "t:3".into()],
            identity_of: Some(descrit_domain::EntityId(ulid::Ulid(7))),
            intrinsic_of: vec![descrit_domain::EntityId(ulid::Ulid(9))],
            replaced_by: Some("new \"name\"".into()),
            vocabulary_name: Some("名前".into()),
            output_category: TermCategory::Meta,
            output_verbatim: false,
        };
        let bindings = Bindings::from([
            ("trigger".to_string(), "alice\n\"v1\"".to_string()),
            (
                "entity".to_string(),
                "01ARZ3NDEKTSV4RRFFQ69G5FAV".to_string(),
            ),
        ]);
        let rules = BTreeMap::from([
            ("a b".to_string(), Some("t:2".to_string())),
            ("z".to_string(), None),
        ]);
        let asset = AssetId::parse(&"ab".repeat(32)).unwrap();
        let (c, d) = ("c".repeat(64), "d".repeat(64));
        let names = ["1girl", "a\\b", "雨", "\u{7f}x"];
        let some_fields = FactFields {
            category: true,
            output_verbatim: true,
            ..FactFields::default()
        };
        for (seed, asset, review, fields) in [
            (None, None, "reviewed", ALL_FIELDS),
            (
                Some("s1"),
                Some(&asset),
                "unreviewed",
                FactFields::default(),
            ),
            (Some(""), Some(&asset), "excluded", some_fields),
        ] {
            let lookup = |n: &str| (n != "雨").then_some(&facts);
            let input = FingerprintInput {
                config_hash: &c,
                bindings: &bindings,
                rule_classes: &rules,
                review,
                asset,
                content_hash: &d,
                seed,
                fields,
            };
            let mut sorted: Vec<&str> = names.to_vec();
            sorted.sort();
            let jsons: Vec<String> = sorted
                .iter()
                .map(|n| fact_json(&fields, lookup(n)))
                .collect();
            let fast = FingerprintPrefix::new(&c, &bindings, &rules, seed, &json!({})).fingerprint(
                asset,
                &d,
                review,
                sorted.iter().copied().zip(jsons.iter().map(String::as_str)),
            );
            assert_eq!(
                fast,
                fingerprint(&input, names.iter().map(|n| (*n, lookup(n))))
            );
        }
        // 测试向量的输入
        let base = FingerprintPrefix::new(
            &c,
            &Bindings::from([("trigger".to_string(), "alice_v1".to_string())]),
            &BTreeMap::from([
                ("long_hair".to_string(), Some("t:2".to_string())),
                ("nope".to_string(), None),
            ]),
            None,
            &json!({}),
        );
        let plain = TermFacts {
            category: TermCategory::General,
            verbatim: false,
            class: "t:1".into(),
            implies: vec!["g:01ARZ3NDEKTSV4RRFFQ69G5FAV".into()],
            identity_of: None,
            intrinsic_of: Vec::new(),
            replaced_by: None,
            vocabulary_name: None,
            output_category: TermCategory::General,
            output_verbatim: false,
        };
        let j = fact_json(&ALL_FIELDS, Some(&plain));
        assert_eq!(
            base.fingerprint(
                None,
                &d,
                "reviewed",
                [("1girl", j.as_str()), ("雨", "null")]
            ),
            FINGERPRINT_VECTOR
        );
    }

    /// 准入未通过的资源的指纹（联调后的修复，§10）：只含准入的配置、审核状态的类别与文档；与 profile 的其它部分、
    /// 绑定、规则中的词条、种子无关（测试向量由 Python 计算）。
    #[test]
    fn admission_skip_fingerprint_vector() {
        let admission =
            json!({"review_states": ["sampled", "verified"], "ratings": null, "require": ["tags"]});
        let d = "d".repeat(64);
        let p = FingerprintPrefix::new(
            &"c".repeat(64),
            &Bindings::new(),
            &BTreeMap::new(),
            None,
            &admission,
        );
        let fp = p.admission_fingerprint(&d, "excluded");
        assert_eq!(
            fp,
            "97d1155ec41aa33354f29664c97f12f940c0c183ce98c49833c4ddc59f68459c"
        );
        let other = FingerprintPrefix::new(
            &"e".repeat(64),
            &Bindings::from([("t".to_string(), "x".to_string())]),
            &BTreeMap::from([("a".to_string(), Some("t:1".to_string()))]),
            Some("s"),
            &admission,
        );
        assert_eq!(other.admission_fingerprint(&d, "excluded"), fp);
        assert_ne!(p.admission_fingerprint(&"f".repeat(64), "excluded"), fp);
        assert_ne!(p.admission_fingerprint(&d, "unreviewed"), fp);
        let wider = FingerprintPrefix::new(
            &"c".repeat(64),
            &Bindings::new(),
            &BTreeMap::new(),
            None,
            &json!({"review_states": ["draft", "sampled", "verified"], "ratings": null, "require": ["tags"]}),
        );
        assert_ne!(wider.admission_fingerprint(&d, "excluded"), fp);
    }

    /// 全部字段（verbatim 之外，管线不读它）进入指纹的配置
    const ALL_FIELDS: FactFields = FactFields {
        category: true,
        class: true,
        implies: true,
        identity_of: true,
        intrinsic_of: true,
        vocabulary_name: true,
        output_category: true,
        output_verbatim: true,
    };

    const FINGERPRINT_VECTOR: &str =
        "8bc91c050125c277bc0ff46a6f84178a5cdb925a850d35b58805ad8fd0bb6326";
    const FINGERPRINT_SHUFFLE_VECTOR: &str =
        "1975cb1d88ba920da8fa5be140e1fd06fe08543854c0800bdf4f9066d62e0256";
}
