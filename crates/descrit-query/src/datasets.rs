//! M3 的读取：profile、数据集与目标、准入漏斗、构建与运行、产物（含追踪）、修补、导出记录（契约 `/api/profiles*`、
//! `/api/datasets*`、`/api/targets*`、`/api/builds*`、`/api/runs*`、`/api/exports*`）。对比见 `compare`。

use descrit_domain::compile::{
    self, Bindings, CompileTrace, OutputWarning, ParamType, ProfileConfig, RequiredField,
    SkipReason, TargetProblem, Trace,
};
use descrit_domain::{
    AssetId, BaselineDocument, BuildId, DatasetId, DatasetStatus, EntityId, ExportId, JobId,
    OutputStatus, PatchState, ProfileId, Rating, ReviewState, RunId, RunStats, RunStatus,
    SkipCounts, TargetId, Timestamp, WarningCounts,
};
use rusqlite::types::Value as Sql;
use rusqlite::{Connection, OptionalExtension, Row, params, params_from_iter};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{Queries, QueryError, QueryResult, cursor, data_err};

pub const PROFILE_VERSION_PAGE_DEFAULT: u32 = 100;
pub const PROFILE_VERSION_PAGE_MAX: u32 = 500;
pub const DATASET_PAGE_DEFAULT: u32 = 100;
pub const DATASET_PAGE_MAX: u32 = 200;
pub const BUILD_PAGE_DEFAULT: u32 = 50;
pub const BUILD_PAGE_MAX: u32 = 200;
pub const OUTPUT_PAGE_DEFAULT: u32 = 200;
pub const OUTPUT_PAGE_MAX: u32 = 500;
pub const PATCH_PAGE_DEFAULT: u32 = 200;
pub const PATCH_PAGE_MAX: u32 = 500;
pub const EXPORT_PAGE_DEFAULT: u32 = 50;
pub const EXPORT_PAGE_MAX: u32 = 200;

pub(crate) fn check_limit(limit: Option<u32>, default: u32, max: u32) -> QueryResult<u32> {
    let limit = limit.unwrap_or(default);
    if !(1..=max).contains(&limit) {
        return Err(QueryError::Invalid(format!("limit must be 1..={max}")));
    }
    Ok(limit)
}

pub(crate) fn ts(r: &Row<'_>, i: usize) -> QueryResult<Timestamp> {
    Timestamp::parse(&r.get::<_, String>(i)?).map_err(data_err)
}

pub(crate) fn ts_opt(r: &Row<'_>, i: usize) -> QueryResult<Option<Timestamp>> {
    r.get::<_, Option<String>>(i)?
        .map(|s| Timestamp::parse(&s).map_err(data_err))
        .transpose()
}

fn json_value(s: &str) -> QueryResult<Value> {
    serde_json::from_str(s).map_err(data_err)
}

fn config_of(json: &str) -> QueryResult<ProfileConfig> {
    ProfileConfig::parse(&json_value(json)?).map_err(data_err)
}

// ---------- 视图 ----------

/// 契约 `ProfileRef`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileRef {
    pub profile_id: ProfileId,
    pub name: String,
    pub current_version: u32,
}

/// 契约 `ProfileListItem`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileListItem {
    pub profile_id: ProfileId,
    pub name: String,
    pub current_version: u32,
    pub params: Value,
    pub target_count: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileList {
    pub items: Vec<ProfileListItem>,
}

/// 契约 `Profile`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileView {
    pub profile_id: ProfileId,
    pub name: String,
    pub current_version: u32,
    pub config: Value,
    pub config_hash: String,
    pub target_count: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 契约 `ProfileVersion`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileVersionView {
    pub profile_id: ProfileId,
    pub version: u32,
    pub config: Value,
    pub config_hash: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileVersionSummary {
    pub version: u32,
    pub config_hash: String,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ProfileVersionPage {
    pub items: Vec<ProfileVersionSummary>,
    pub next_cursor: Option<String>,
}

/// 契约 `DatasetRef`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DatasetRef {
    pub dataset_id: DatasetId,
    pub name: String,
}

/// 契约 `TargetRef`。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TargetRef {
    pub target_id: TargetId,
    pub name: String,
}

/// 契约 `BuildRef`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BuildRef {
    pub build_id: BuildId,
    pub seq: u64,
    pub label: Option<String>,
}

/// 契约 `PatchStaleIssue.asset`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PatchAssetRef {
    pub asset_id: AssetId,
    pub title: String,
    pub purged: bool,
}

/// 契约 `PatchStaleIssue.run`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PatchRunRef {
    pub run_id: RunId,
    pub build_id: BuildId,
    pub build_seq: u64,
}

/// 契约 `RunStats`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct RunStatsView {
    pub members: u64,
    pub processed: u64,
    pub ok: u64,
    pub patched: u64,
    pub skipped: SkipCounts,
    pub failed: u64,
    pub cache_hits: u64,
    pub patch_stale: u64,
    pub warnings: WarningCounts,
    pub patch_rate: Option<f64>,
}

impl From<RunStats> for RunStatsView {
    fn from(s: RunStats) -> Self {
        Self {
            members: s.members,
            processed: s.processed,
            ok: s.ok,
            patched: s.patched,
            skipped: s.skipped,
            failed: s.failed,
            cache_hits: s.cache_hits,
            patch_stale: s.patch_stale,
            warnings: s.warnings,
            patch_rate: s.patch_rate(),
        }
    }
}

/// 契约 `CompileRun`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompileRunView {
    pub run_id: RunId,
    pub build_id: BuildId,
    pub target_id: TargetId,
    pub target_name: String,
    pub profile_id: ProfileId,
    pub profile_version: u32,
    pub bindings: Bindings,
    pub compiler_version: String,
    pub resolved_seed: Option<String>,
    pub force: bool,
    pub status: RunStatus,
    pub job_id: Option<JobId>,
    pub stats: RunStatsView,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// 契约 `Build`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BuildView {
    pub build_id: BuildId,
    pub dataset_id: DatasetId,
    pub seq: u64,
    pub label: Option<String>,
    pub note: Option<String>,
    pub member_count: u64,
    pub purged_count: u64,
    pub runs: Vec<CompileRunView>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct BuildPage {
    pub items: Vec<BuildView>,
    pub next_cursor: Option<String>,
}

/// 契约 `Target`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetView {
    pub target_id: TargetId,
    pub dataset_id: DatasetId,
    pub name: String,
    pub profile: ProfileRef,
    pub profile_version: Option<u32>,
    pub resolved_version: u32,
    pub bindings: Bindings,
    pub export: Value,
    pub problems: Vec<TargetProblem>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 契约 `DatasetListItem`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DatasetListItem {
    pub dataset_id: DatasetId,
    pub name: String,
    pub description: Option<String>,
    pub status: DatasetStatus,
    pub member_count: u64,
    pub target_count: u64,
    pub latest_build: Option<BuildView>,
    pub open_patch_stale: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DatasetPage {
    pub items: Vec<DatasetListItem>,
    pub next_cursor: Option<String>,
}

/// 契约 `Dataset`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DatasetView {
    pub dataset_id: DatasetId,
    pub name: String,
    pub description: Option<String>,
    pub status: DatasetStatus,
    pub member_count: u64,
    pub trashed_member_count: u64,
    pub targets: Vec<TargetView>,
    pub latest_build: Option<BuildView>,
    pub open_patch_stale: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 契约 `TargetFunnel`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct TargetFunnel {
    pub target_id: TargetId,
    pub profile_version: u32,
    pub state_ok: u64,
    pub rating_ok: u64,
    pub admitted: u64,
    pub unannotated: u64,
    pub unreviewed: u64,
}

/// 契约 `DatasetFunnel`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct DatasetFunnel {
    pub members: u64,
    pub targets: Vec<TargetFunnel>,
}

/// 契约 `OutputSummary`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputSummary {
    pub asset_id: AssetId,
    pub title: String,
    pub purged: bool,
    pub status: OutputStatus,
    pub skip_reason: Option<SkipReason>,
    pub text: Option<String>,
    pub patch: PatchState,
    pub warnings: Vec<OutputWarning>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputPage {
    pub items: Vec<OutputSummary>,
    pub next_cursor: Option<String>,
    pub total: u64,
}

/// 契约 `Patch`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PatchView {
    pub target_id: TargetId,
    pub asset_id: AssetId,
    pub title: String,
    pub purged: bool,
    pub text: String,
    pub note: Option<String>,
    pub base_fingerprint: String,
    pub run_id: Option<RunId>,
    pub stale: bool,
    pub updated_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PatchPage {
    pub items: Vec<PatchView>,
    pub next_cursor: Option<String>,
}

/// 契约 `OutputDetail`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputDetail {
    pub asset_id: AssetId,
    pub title: String,
    pub purged: bool,
    pub status: OutputStatus,
    pub skip_reason: Option<SkipReason>,
    pub text: Option<String>,
    pub compiled_text: Option<String>,
    pub patch: PatchState,
    pub warnings: Vec<OutputWarning>,
    pub input_fingerprint: String,
    pub cache_hit: bool,
    pub trace: CompileTrace,
    pub patch_record: Option<PatchView>,
    /// 该目标对该资源最近一次的运行（创建得最晚、产生了非 skipped 产物的运行）：修补只能针对它
    pub latest_run: Option<PatchRunRef>,
}

/// 契约 `ExportRecord`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExportRecordView {
    pub export_id: ExportId,
    pub dataset: DatasetRef,
    pub target: TargetRef,
    pub build: BuildRef,
    pub run_id: RunId,
    pub export: Value,
    pub path: String,
    pub status: RunStatus,
    pub job_id: Option<JobId>,
    pub exported: u64,
    pub skipped: u64,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ExportPage {
    pub items: Vec<ExportRecordView>,
    pub next_cursor: Option<String>,
}

// ---------- 行 ----------

fn parse<T>(s: &str, f: fn(&str) -> Result<T, descrit_domain::IdError>) -> QueryResult<T> {
    f(s).map_err(data_err)
}

const RUN_COLUMNS: &str = "r.run_id, r.build_id, r.target_id, t.name, r.profile_id, r.profile_version, \
     r.bindings_json, r.compiler_version, r.resolved_seed, r.force, r.status, r.job_id, r.stats_json, \
     r.created_at, r.finished_at";

fn run_view(r: &Row<'_>) -> QueryResult<CompileRunView> {
    let stats: RunStats = serde_json::from_str(&r.get::<_, String>(12)?).map_err(data_err)?;
    Ok(CompileRunView {
        run_id: parse(&r.get::<_, String>(0)?, RunId::parse)?,
        build_id: parse(&r.get::<_, String>(1)?, BuildId::parse)?,
        target_id: parse(&r.get::<_, String>(2)?, TargetId::parse)?,
        target_name: r.get(3)?,
        profile_id: parse(&r.get::<_, String>(4)?, ProfileId::parse)?,
        profile_version: r.get(5)?,
        bindings: serde_json::from_str(&r.get::<_, String>(6)?).map_err(data_err)?,
        compiler_version: r.get(7)?,
        resolved_seed: r.get(8)?,
        force: r.get(9)?,
        status: RunStatus::parse(&r.get::<_, String>(10)?).ok_or_else(|| data_err("run status"))?,
        job_id: r
            .get::<_, Option<String>>(11)?
            .map(|j| parse(&j, JobId::parse))
            .transpose()?,
        stats: stats.into(),
        created_at: ts(r, 13)?,
        finished_at: ts_opt(r, 14)?,
    })
}

fn runs_of(conn: &Connection, build: &str) -> QueryResult<Vec<CompileRunView>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {RUN_COLUMNS} FROM compile_runs r JOIN dataset_targets t ON t.target_id = r.target_id
          WHERE r.build_id = ?1 ORDER BY t.name, r.rid"
    ))?;
    let mut rows = st.query([build])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(run_view(r)?);
    }
    Ok(out)
}

const BUILD_COLUMNS: &str = "b.build_id, b.dataset_id, b.seq, b.label, b.note, s.member_count, s.purged_count, b.created_at";

fn build_view(conn: &Connection, r: &Row<'_>) -> QueryResult<BuildView> {
    let id: String = r.get(0)?;
    Ok(BuildView {
        runs: runs_of(conn, &id)?,
        build_id: parse(&id, BuildId::parse)?,
        dataset_id: parse(&r.get::<_, String>(1)?, DatasetId::parse)?,
        seq: r.get::<_, i64>(2)? as u64,
        label: r.get(3)?,
        note: r.get(4)?,
        member_count: r.get::<_, i64>(5)? as u64,
        purged_count: r.get::<_, i64>(6)?.max(0) as u64,
        created_at: ts(r, 7)?,
    })
}

fn build_by_id(conn: &Connection, id: &str) -> QueryResult<Option<BuildView>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {BUILD_COLUMNS} FROM builds b JOIN snapshots s ON s.snapshot_id = b.snapshot_id
          WHERE b.build_id = ?1"
    ))?;
    let mut rows = st.query([id])?;
    match rows.next()? {
        Some(r) => Ok(Some(build_view(conn, r)?)),
        None => Ok(None),
    }
}

/// 目标对资源最近一次的运行：所属构建 seq 最大、产生了非 skipped 产物的运行（与 app 的 `DatasetTx::latest_output` 同一
/// 定义：PatchStaleIssue.run、OutputDetail.latest_run 与修补写入的 409 都用它，§8.1 第 20 条）。
fn latest_run(conn: &Connection, target: &str, asset: &str) -> QueryResult<Option<PatchRunRef>> {
    let run: Option<(String, String, i64)> = conn
        .prepare_cached(
            "SELECT r.run_id, r.build_id, b.seq FROM compile_runs r
               JOIN builds b ON b.build_id = r.build_id
               JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.asset_id = ?2
               JOIN outputs o ON o.run = r.rid AND o.seq = e.seq
              WHERE r.target_id = ?1 AND o.status <> 'skipped' ORDER BY b.seq DESC LIMIT 1",
        )?
        .query_row(params![target, asset], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })
        .optional()?;
    run.map(|(r, b, seq)| {
        Ok(PatchRunRef {
            run_id: parse(&r, RunId::parse)?,
            build_id: parse(&b, BuildId::parse)?,
            build_seq: seq as u64,
        })
    })
    .transpose()
}

fn latest_build(conn: &Connection, dataset: &str) -> QueryResult<Option<BuildView>> {
    let id: Option<String> = conn
        .prepare_cached(
            "SELECT build_id FROM builds WHERE dataset_id = ?1 ORDER BY seq DESC LIMIT 1",
        )?
        .query_row([dataset], |r| r.get(0))
        .optional()?;
    match id {
        Some(id) => build_by_id(conn, &id),
        None => Ok(None),
    }
}

/// 目标解析到的版本与配置。
fn target_config(
    conn: &Connection,
    profile: &str,
    fixed: Option<u32>,
) -> QueryResult<(u32, ProfileConfig, ProfileRef)> {
    let (name, current): (String, u32) = conn
        .prepare_cached("SELECT name, current_version FROM profiles WHERE profile_id = ?1")?
        .query_row([profile], |r| Ok((r.get(0)?, r.get(1)?)))?;
    let version = fixed.unwrap_or(current);
    let json: String = conn
        .prepare_cached(
            "SELECT config_json FROM profile_versions WHERE profile_id = ?1 AND version = ?2",
        )?
        .query_row(params![profile, version], |r| r.get(0))?;
    Ok((
        version,
        config_of(&json)?,
        ProfileRef {
            profile_id: parse(profile, ProfileId::parse)?,
            name,
            current_version: current,
        },
    ))
}

fn problems(
    conn: &Connection,
    config: &ProfileConfig,
    bindings: &Bindings,
) -> QueryResult<Vec<TargetProblem>> {
    let mut entities = config.rule_entities();
    for (name, d) in &config.params {
        if d.kind == ParamType::Entity
            && let Some(id) = bindings.get(name).and_then(|v| EntityId::parse(v).ok())
        {
            entities.push(id);
        }
    }
    let mut existing = std::collections::BTreeSet::new();
    let mut st =
        conn.prepare_cached("SELECT EXISTS (SELECT 1 FROM entities WHERE entity_id = ?1)")?;
    for e in entities {
        if st.query_row([e.to_string()], |r| r.get::<_, bool>(0))? {
            existing.insert(e);
        }
    }
    let vocabulary = match config.render.target_vocabulary {
        Some(v) => conn
            .prepare_cached(
                "SELECT EXISTS (SELECT 1 FROM reference_vocabularies WHERE vocabulary_id = ?1)",
            )?
            .query_row([v.to_string()], |r| r.get::<_, bool>(0))?,
        None => true,
    };
    Ok(compile::target_problems(
        config,
        bindings,
        &mut |e| existing.contains(&e),
        &mut |_| vocabulary,
    ))
}

const TARGET_COLUMNS: &str = "target_id, dataset_id, name, profile_id, profile_version, bindings_json, \
     export_params_json, created_at, updated_at";

fn target_view(conn: &Connection, r: &Row<'_>) -> QueryResult<TargetView> {
    let profile: String = r.get(3)?;
    let fixed: Option<u32> = r.get(4)?;
    let bindings: Bindings = serde_json::from_str(&r.get::<_, String>(5)?).map_err(data_err)?;
    let (resolved, config, profile_ref) = target_config(conn, &profile, fixed)?;
    Ok(TargetView {
        target_id: parse(&r.get::<_, String>(0)?, TargetId::parse)?,
        dataset_id: parse(&r.get::<_, String>(1)?, DatasetId::parse)?,
        name: r.get(2)?,
        problems: problems(conn, &config, &bindings)?,
        profile: profile_ref,
        profile_version: fixed,
        resolved_version: resolved,
        bindings,
        export: json_value(&r.get::<_, String>(6)?)?,
        created_at: ts(r, 7)?,
        updated_at: ts(r, 8)?,
    })
}

fn targets_of(conn: &Connection, dataset: &str) -> QueryResult<Vec<TargetView>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {TARGET_COLUMNS} FROM dataset_targets WHERE dataset_id = ?1 ORDER BY name, target_id"
    ))?;
    let mut rows = st.query([dataset])?;
    let mut out = Vec::new();
    while let Some(r) = rows.next()? {
        out.push(target_view(conn, r)?);
    }
    Ok(out)
}

/// (active 成员数, 回收站中的成员数)。
fn member_counts(conn: &Connection, dsid: i64) -> QueryResult<(u64, u64)> {
    let mut st = conn.prepare_cached(
        "SELECT a.status = 'active', COUNT(*) FROM dataset_members m CROSS JOIN assets a ON a.rid = m.rid
          WHERE m.dsid = ?1 GROUP BY 1",
    )?;
    let mut rows = st.query([dsid])?;
    let (mut active, mut trashed) = (0, 0);
    while let Some(r) = rows.next()? {
        let n = r.get::<_, i64>(1)? as u64;
        if r.get::<_, bool>(0)? {
            active = n;
        } else {
            trashed = n;
        }
    }
    Ok((active, trashed))
}

/// 该数据集各目标 open 的 patch_stale 问题数（问题的主题以 target_id 开头）。
fn open_patch_stale(conn: &Connection, dataset: &str) -> QueryResult<u64> {
    Ok(conn
        .prepare_cached(
            "SELECT COUNT(*) FROM issues WHERE kind = 'patch_stale' AND status = 'open'
               AND substr(subject, 1, 26) IN (SELECT target_id FROM dataset_targets WHERE dataset_id = ?1)",
        )?
        .query_row([dataset], |r| r.get::<_, i64>(0))? as u64)
}

const DATASET_COLUMNS: &str = "dsid, dataset_id, name, description, status, created_at, updated_at";

struct DatasetRow {
    dsid: i64,
    id: String,
    name: String,
    description: Option<String>,
    status: DatasetStatus,
    created_at: Timestamp,
    updated_at: Timestamp,
}

fn dataset_row(r: &Row<'_>) -> QueryResult<DatasetRow> {
    Ok(DatasetRow {
        dsid: r.get(0)?,
        id: r.get(1)?,
        name: r.get(2)?,
        description: r.get(3)?,
        status: DatasetStatus::parse(&r.get::<_, String>(4)?)
            .ok_or_else(|| data_err("dataset status"))?,
        created_at: ts(r, 5)?,
        updated_at: ts(r, 6)?,
    })
}

#[derive(Serialize, Deserialize)]
struct NameCursor {
    name: String,
    id: String,
}

#[derive(Serialize, Deserialize)]
struct TimeCursor {
    created_at: String,
    id: String,
}

/// 准入漏斗中一组成员的特征。
struct Group {
    state: ReviewState,
    rating: Option<Rating>,
    tags: bool,
    nl: bool,
    items: bool,
    n: u64,
}

impl Queries {
    // ---------- profile ----------

    fn profile_target_count(conn: &Connection, id: &str) -> QueryResult<u64> {
        Ok(conn
            .prepare_cached("SELECT COUNT(*) FROM dataset_targets WHERE profile_id = ?1")?
            .query_row([id], |r| r.get::<_, i64>(0))? as u64)
    }

    /// profile 列表（按 name 升序）。
    pub fn profiles(&self) -> QueryResult<ProfileList> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(
                "SELECT p.profile_id, p.name, p.current_version, p.created_at, p.updated_at, v.config_json
                   FROM profiles p JOIN profile_versions v ON v.profile_id = p.profile_id AND v.version = p.current_version
                  ORDER BY p.name, p.profile_id",
            )?;
            let mut rows = st.query([])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                let id: String = r.get(0)?;
                let config = json_value(&r.get::<_, String>(5)?)?;
                items.push(ProfileListItem {
                    target_count: Self::profile_target_count(conn, &id)?,
                    profile_id: parse(&id, ProfileId::parse)?,
                    name: r.get(1)?,
                    current_version: r.get(2)?,
                    params: config["params"].clone(),
                    created_at: ts(r, 3)?,
                    updated_at: ts(r, 4)?,
                });
            }
            Ok(ProfileList { items })
        })
    }

    /// profile 详情（当前版本的配置）。
    pub fn profile(&self, id: ProfileId) -> QueryResult<Option<ProfileView>> {
        self.with(|conn| {
            let row = conn
                .prepare_cached(
                    "SELECT p.name, p.current_version, p.created_at, p.updated_at, v.config_json, v.config_hash
                       FROM profiles p JOIN profile_versions v ON v.profile_id = p.profile_id AND v.version = p.current_version
                      WHERE p.profile_id = ?1",
                )?
                .query_row([id.to_string()], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, u32>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, String>(5)?,
                    ))
                })
                .optional()?;
            let Some((name, current, created, updated, json, hash)) = row else {
                return Ok(None);
            };
            Ok(Some(ProfileView {
                profile_id: id,
                name,
                current_version: current,
                config: json_value(&json)?,
                config_hash: hash,
                target_count: Self::profile_target_count(conn, &id.to_string())?,
                created_at: Timestamp::parse(&created).map_err(data_err)?,
                updated_at: Timestamp::parse(&updated).map_err(data_err)?,
            }))
        })
    }

    /// 版本历史（version 倒序）；profile 不存在时为 None。
    pub fn profile_versions(
        &self,
        id: ProfileId,
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<ProfileVersionPage>> {
        let limit = check_limit(
            limit,
            PROFILE_VERSION_PAGE_DEFAULT,
            PROFILE_VERSION_PAGE_MAX,
        )?;
        let before: Option<u32> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let exists: bool = conn
                .prepare_cached("SELECT EXISTS (SELECT 1 FROM profiles WHERE profile_id = ?1)")?
                .query_row([id.to_string()], |r| r.get(0))?;
            if !exists {
                return Ok(None);
            }
            let mut st = conn.prepare_cached(
                "SELECT version, config_hash, created_at FROM profile_versions
                  WHERE profile_id = ?1 AND version < ?2 ORDER BY version DESC LIMIT ?3",
            )?;
            let mut rows = st.query(params![
                id.to_string(),
                before.map_or(i64::MAX, i64::from),
                i64::from(limit) + 1
            ])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(ProfileVersionSummary {
                    version: r.get(0)?,
                    config_hash: r.get(1)?,
                    created_at: ts(r, 2)?,
                });
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                Some(cursor::encode(&items.last().expect("non-empty").version))
            } else {
                None
            };
            Ok(Some(ProfileVersionPage { items, next_cursor }))
        })
    }

    pub fn profile_version(
        &self,
        id: ProfileId,
        version: u32,
    ) -> QueryResult<Option<ProfileVersionView>> {
        self.with(|conn| {
            let row = conn
                .prepare_cached(
                    "SELECT config_json, config_hash, created_at FROM profile_versions
                      WHERE profile_id = ?1 AND version = ?2",
                )?
                .query_row(params![id.to_string(), version], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                    ))
                })
                .optional()?;
            row.map(|(json, hash, created)| {
                Ok(ProfileVersionView {
                    profile_id: id,
                    version,
                    config: json_value(&json)?,
                    config_hash: hash,
                    created_at: Timestamp::parse(&created).map_err(data_err)?,
                })
            })
            .transpose()
        })
    }

    // ---------- 数据集 ----------

    /// 数据集列表（按 name 升序）；`statuses` 为空时只有 active。
    pub fn datasets(
        &self,
        statuses: &[DatasetStatus],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<DatasetPage> {
        let limit = check_limit(limit, DATASET_PAGE_DEFAULT, DATASET_PAGE_MAX)?;
        let after: Option<NameCursor> = cursor_str.map(cursor::decode).transpose()?;
        let statuses: Vec<DatasetStatus> = if statuses.is_empty() {
            vec![DatasetStatus::Active]
        } else {
            statuses.to_vec()
        };
        self.with(|conn| {
            let mut params: Vec<Sql> = statuses
                .iter()
                .map(|s| Sql::from(s.as_str().to_string()))
                .collect();
            let mut sql = format!(
                "SELECT {DATASET_COLUMNS} FROM datasets WHERE status IN ({})",
                vec!["?"; statuses.len()].join(", ")
            );
            if let Some(c) = &after {
                sql.push_str(" AND (name, dataset_id) > (?, ?)");
                params.push(Sql::from(c.name.clone()));
                params.push(Sql::from(c.id.clone()));
            }
            sql.push_str(" ORDER BY name, dataset_id LIMIT ?");
            params.push(Sql::Integer(i64::from(limit) + 1));
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut list = Vec::new();
            while let Some(r) = rows.next()? {
                list.push(dataset_row(r)?);
            }
            drop(rows);
            let next_cursor = if list.len() > limit as usize {
                list.truncate(limit as usize);
                let last = list.last().expect("non-empty");
                Some(cursor::encode(&NameCursor {
                    name: last.name.clone(),
                    id: last.id.clone(),
                }))
            } else {
                None
            };
            let mut items = Vec::with_capacity(list.len());
            for d in list {
                let (active, _) = member_counts(conn, d.dsid)?;
                let target_count: i64 = conn
                    .prepare_cached("SELECT COUNT(*) FROM dataset_targets WHERE dataset_id = ?1")?
                    .query_row([&d.id], |r| r.get(0))?;
                items.push(DatasetListItem {
                    latest_build: latest_build(conn, &d.id)?,
                    open_patch_stale: open_patch_stale(conn, &d.id)?,
                    dataset_id: parse(&d.id, DatasetId::parse)?,
                    name: d.name,
                    description: d.description,
                    status: d.status,
                    member_count: active,
                    target_count: target_count as u64,
                    created_at: d.created_at,
                    updated_at: d.updated_at,
                });
            }
            Ok(DatasetPage { items, next_cursor })
        })
    }

    /// 数据集详情（含目标列表）。
    pub fn dataset(&self, id: DatasetId) -> QueryResult<Option<DatasetView>> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(&format!(
                "SELECT {DATASET_COLUMNS} FROM datasets WHERE dataset_id = ?1"
            ))?;
            let mut rows = st.query([id.to_string()])?;
            let Some(r) = rows.next()? else {
                return Ok(None);
            };
            let d = dataset_row(r)?;
            drop(rows);
            let (active, trashed) = member_counts(conn, d.dsid)?;
            Ok(Some(DatasetView {
                targets: targets_of(conn, &d.id)?,
                latest_build: latest_build(conn, &d.id)?,
                open_patch_stale: open_patch_stale(conn, &d.id)?,
                dataset_id: id,
                name: d.name,
                description: d.description,
                status: d.status,
                member_count: active,
                trashed_member_count: trashed,
                created_at: d.created_at,
                updated_at: d.updated_at,
            }))
        })
    }

    pub fn target(&self, id: TargetId) -> QueryResult<Option<TargetView>> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(&format!(
                "SELECT {TARGET_COLUMNS} FROM dataset_targets WHERE target_id = ?1"
            ))?;
            let mut rows = st.query([id.to_string()])?;
            match rows.next()? {
                Some(r) => Ok(Some(target_view(conn, r)?)),
                None => Ok(None),
            }
        })
    }

    /// 准入漏斗：对 active 成员按每个目标解析到的版本的准入条件计数（只读基准的列，不编译）。
    pub fn dataset_funnel(&self, id: DatasetId) -> QueryResult<Option<DatasetFunnel>> {
        self.with(|conn| {
            let dsid: Option<i64> = conn
                .prepare_cached("SELECT dsid FROM datasets WHERE dataset_id = ?1")?
                .query_row([id.to_string()], |r| r.get(0))
                .optional()?;
            let Some(dsid) = dsid else {
                return Ok(None);
            };
            let mut st = conn.prepare_cached(
                "SELECT b.review_state, b.rating, b.tag_count > 0, b.nl IS NOT NULL, b.item_count > 0, COUNT(*)
                   FROM dataset_members m CROSS JOIN assets a ON a.rid = m.rid CROSS JOIN baselines b ON b.rid = m.rid
                  WHERE m.dsid = ?1 AND a.status = 'active' GROUP BY 1, 2, 3, 4, 5",
            )?;
            let mut rows = st.query([dsid])?;
            let mut groups = Vec::new();
            while let Some(r) = rows.next()? {
                groups.push(Group {
                    state: ReviewState::parse(&r.get::<_, String>(0)?).ok_or_else(|| data_err("review state"))?,
                    rating: r
                        .get::<_, Option<String>>(1)?
                        .map(|s| Rating::parse(&s).ok_or_else(|| data_err("rating")))
                        .transpose()?,
                    tags: r.get(2)?,
                    nl: r.get(3)?,
                    items: r.get(4)?,
                    n: r.get::<_, i64>(5)? as u64,
                });
            }
            drop(rows);
            let members = groups.iter().map(|g| g.n).sum();
            let mut targets = Vec::new();
            let mut st = conn.prepare_cached(
                "SELECT target_id, profile_id, profile_version FROM dataset_targets WHERE dataset_id = ?1
                  ORDER BY name, target_id",
            )?;
            let list: Vec<(String, String, Option<u32>)> = st
                .query_map([id.to_string()], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
                .collect::<rusqlite::Result<_>>()?;
            for (target, profile, fixed) in list {
                let (version, config, _) = target_config(conn, &profile, fixed)?;
                let a = &config.admission;
                let mut f = TargetFunnel {
                    target_id: parse(&target, TargetId::parse)?,
                    profile_version: version,
                    state_ok: 0,
                    rating_ok: 0,
                    admitted: 0,
                    unannotated: 0,
                    unreviewed: 0,
                };
                for g in &groups {
                    if !a.review_states.contains(&g.state) {
                        continue;
                    }
                    f.state_ok += g.n;
                    if let Some(ratings) = &a.ratings
                        && !g.rating.is_some_and(|r| ratings.contains(&r))
                    {
                        continue;
                    }
                    f.rating_ok += g.n;
                    let ok = a.require.iter().all(|field| match field {
                        RequiredField::Tags => g.tags,
                        RequiredField::Nl => g.nl,
                        RequiredField::Items => g.items,
                    });
                    if !ok {
                        continue;
                    }
                    f.admitted += g.n;
                    match g.state {
                        ReviewState::Empty => f.unannotated += g.n,
                        ReviewState::Draft | ReviewState::Derived => f.unreviewed += g.n,
                        ReviewState::Sampled | ReviewState::Verified => {}
                    }
                }
                targets.push(f);
            }
            Ok(Some(DatasetFunnel { members, targets }))
        })
    }

    // ---------- 构建与运行 ----------

    /// 构建历史（seq 倒序）；数据集不存在时为 None。
    pub fn builds(
        &self,
        dataset: DatasetId,
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<BuildPage>> {
        let limit = check_limit(limit, BUILD_PAGE_DEFAULT, BUILD_PAGE_MAX)?;
        let before: Option<u64> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let exists: bool = conn
                .prepare_cached("SELECT EXISTS (SELECT 1 FROM datasets WHERE dataset_id = ?1)")?
                .query_row([dataset.to_string()], |r| r.get(0))?;
            if !exists {
                return Ok(None);
            }
            let mut st = conn.prepare_cached(&format!(
                "SELECT {BUILD_COLUMNS} FROM builds b JOIN snapshots s ON s.snapshot_id = b.snapshot_id
                  WHERE b.dataset_id = ?1 AND b.seq < ?2 ORDER BY b.seq DESC LIMIT ?3"
            ))?;
            let mut rows = st.query(params![
                dataset.to_string(),
                before.map_or(i64::MAX, |s| s as i64),
                i64::from(limit) + 1
            ])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(build_view(conn, r)?);
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                Some(cursor::encode(&items.last().expect("non-empty").seq))
            } else {
                None
            };
            Ok(Some(BuildPage { items, next_cursor }))
        })
    }

    pub fn build(&self, id: BuildId) -> QueryResult<Option<BuildView>> {
        self.with(|conn| build_by_id(conn, &id.to_string()))
    }

    pub fn run(&self, id: RunId) -> QueryResult<Option<CompileRunView>> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(&format!(
                "SELECT {RUN_COLUMNS} FROM compile_runs r JOIN dataset_targets t ON t.target_id = r.target_id
                  WHERE r.run_id = ?1"
            ))?;
            let mut rows = st.query([id.to_string()])?;
            match rows.next()? {
                Some(r) => Ok(Some(run_view(r)?)),
                None => Ok(None),
            }
        })
    }

    // ---------- 产物 ----------

    /// 产物表（按快照顺序），各筛选条件取交集；运行不存在时为 None。
    pub fn outputs(
        &self,
        run: RunId,
        statuses: &[OutputStatus],
        patches: &[PatchState],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<OutputPage>> {
        let limit = check_limit(limit, OUTPUT_PAGE_DEFAULT, OUTPUT_PAGE_MAX)?;
        let after: Option<u64> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let Some((rid, snapshot)) = run_keys(conn, run)? else {
                return Ok(None);
            };
            let mut filter = String::new();
            let mut fparams: Vec<Sql> = Vec::new();
            if !statuses.is_empty() {
                filter.push_str(&format!(" AND o.status IN ({})", vec!["?"; statuses.len()].join(", ")));
                fparams.extend(statuses.iter().map(|s| Sql::from(s.as_str().to_string())));
            }
            if !patches.is_empty() {
                filter.push_str(&format!(" AND o.patch IN ({})", vec!["?"; patches.len()].join(", ")));
                fparams.extend(patches.iter().map(|s| Sql::from(s.as_str().to_string())));
            }
            let mut count_params = vec![Sql::Integer(rid)];
            count_params.extend(fparams.iter().cloned());
            let total: i64 = conn
                .prepare_cached(&format!("SELECT COUNT(*) FROM outputs o WHERE o.run = ?{filter}"))?
                .query_row(params_from_iter(count_params.iter()), |r| r.get(0))?;
            let mut params = vec![Sql::Integer(snapshot), Sql::Integer(rid)];
            params.extend(fparams);
            params.push(Sql::Integer(after.map_or(-1, |s| s as i64)));
            params.push(Sql::Integer(i64::from(limit) + 1));
            let sql = format!(
                "SELECT o.seq, e.asset_id, e.purged, COALESCE(a.title, ''), o.status, o.skip_reason, o.patch,
                        o.warnings, CASE WHEN o.patch_hash IS NULL THEN c.text ELSE pb.body END
                   FROM outputs o
                   CROSS JOIN snapshot_entries e ON e.snapshot_id = ? AND e.seq = o.seq
                   LEFT JOIN assets a ON e.purged = 0 AND a.asset_id = e.asset_id
                   CROSS JOIN output_cache c ON c.input_fingerprint = o.input_fingerprint
                   LEFT JOIN blobs pb ON pb.hash = o.patch_hash
                  WHERE o.run = ?{filter} AND o.seq > ? ORDER BY o.seq LIMIT ?"
            );
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push((r.get::<_, i64>(0)? as u64, output_summary(r)?));
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                Some(cursor::encode(&items.last().expect("non-empty").0))
            } else {
                None
            };
            Ok(Some(OutputPage {
                items: items.into_iter().map(|(_, o)| o).collect(),
                next_cursor,
                total: total.max(0) as u64,
            }))
        })
    }

    /// 产物详情（追踪、指纹、是否命中缓存、修补）；运行中没有该资源的产物时为 None。
    pub fn output(&self, run: RunId, asset: &AssetId) -> QueryResult<Option<OutputDetail>> {
        self.with(|conn| {
            let row = conn
                .prepare_cached(
                    "SELECT e.purged, COALESCE(a.title, ''), o.status, o.skip_reason, o.patch, o.warnings,
                            o.input_fingerprint, o.cache_hit, pb.body, c.text, c.trace_json, e.content_hash,
                            e.revision, e.review_state, v.config_json, r.target_id
                       FROM compile_runs r
                       CROSS JOIN snapshot_entries e ON e.snapshot_id = r.snapshot_id AND e.asset_id = ?2
                       CROSS JOIN outputs o ON o.run = r.rid AND o.seq = e.seq
                       LEFT JOIN assets a ON e.purged = 0 AND a.asset_id = e.asset_id
                       CROSS JOIN output_cache c ON c.input_fingerprint = o.input_fingerprint
                       LEFT JOIN blobs pb ON pb.hash = o.patch_hash
                       CROSS JOIN profile_versions v ON v.profile_id = r.profile_id AND v.version = r.profile_version
                      WHERE r.run_id = ?1",
                )?
                .query_row(params![run.to_string(), asset.as_str()], |r| {
                    Ok((
                        r.get::<_, bool>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, Option<String>>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, u8>(5)?,
                        r.get::<_, String>(6)?,
                        r.get::<_, bool>(7)?,
                        r.get::<_, Option<String>>(8)?,
                        r.get::<_, Option<String>>(9)?,
                        r.get::<_, String>(10)?,
                        r.get::<_, String>(11)?,
                        (r.get::<_, i64>(12)?, r.get::<_, String>(13)?, r.get::<_, String>(14)?, r.get::<_, String>(15)?),
                    ))
                })
                .optional()?;
            let Some((purged, title, status, skip, patch, warnings, fp, hit, patch_text, compiled, trace, hash, rest)) = row
            else {
                return Ok(None);
            };
            let (revision, state, config_json, target) = rest;
            let status = OutputStatus::parse(&status).ok_or_else(|| data_err("output status"))?;
            let skip_reason = skip.map(|s| SkipReason::parse(&s).ok_or_else(|| data_err("skip reason"))).transpose()?;
            let review_state = ReviewState::parse(&state).ok_or_else(|| data_err("review state"))?;
            let body: Option<String> = conn
                .prepare_cached("SELECT body FROM blobs WHERE hash = ?1")?
                .query_row([&hash], |r| r.get(0))
                .optional()?;
            let doc: BaselineDocument =
                serde_json::from_str(&body.ok_or_else(|| data_err(format!("blob {hash} is missing")))?)
                    .map_err(data_err)?;
            let trace: Trace = serde_json::from_str(&trace).map_err(data_err)?;
            let config = config_of(&config_json)?;
            let text = if status == OutputStatus::Patched {
                patch_text
            } else {
                compiled.clone()
            };
            let target = parse(&target, TargetId::parse)?;
            Ok(Some(OutputDetail {
                trace: trace.expand(&doc.content(), revision as u64, review_state, &config, compiled.clone()),
                patch_record: patch_view(conn, target, asset)?,
                latest_run: latest_run(conn, &target.to_string(), asset.as_str())?,
                asset_id: asset.clone(),
                title,
                purged,
                status,
                skip_reason,
                text,
                compiled_text: compiled,
                patch: PatchState::parse(&patch).ok_or_else(|| data_err("patch state"))?,
                warnings: OutputWarning::from_bits(warnings),
                input_fingerprint: fp,
                cache_hit: hit,
            }))
        })
    }

    // ---------- 修补 ----------

    /// 目标的修补（按 asset_id 升序）；目标不存在时为 None。
    pub fn patches(
        &self,
        target: TargetId,
        stale: Option<bool>,
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<PatchPage>> {
        let limit = check_limit(limit, PATCH_PAGE_DEFAULT, PATCH_PAGE_MAX)?;
        let after: Option<String> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let exists: bool = conn
                .prepare_cached(
                    "SELECT EXISTS (SELECT 1 FROM dataset_targets WHERE target_id = ?1)",
                )?
                .query_row([target.to_string()], |r| r.get(0))?;
            if !exists {
                return Ok(None);
            }
            let mut st = conn.prepare_cached(&format!(
                "SELECT {PATCH_COLUMNS} FROM patches p LEFT JOIN assets a ON a.asset_id = p.asset_id
                   JOIN blobs b ON b.hash = p.content_hash
                  WHERE p.target_id = ?1 AND (?2 IS NULL OR p.stale = ?2) AND p.asset_id > ?3
                  ORDER BY p.asset_id LIMIT ?4"
            ))?;
            let mut rows = st.query(params![
                target.to_string(),
                stale,
                after.unwrap_or_default(),
                i64::from(limit) + 1
            ])?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(patch_row(r)?);
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                Some(cursor::encode(
                    &items.last().expect("non-empty").asset_id.to_string(),
                ))
            } else {
                None
            };
            Ok(Some(PatchPage { items, next_cursor }))
        })
    }

    pub fn patch(&self, target: TargetId, asset: &AssetId) -> QueryResult<Option<PatchView>> {
        self.with(|conn| patch_view(conn, target, asset))
    }

    // ---------- 导出记录 ----------

    /// 导出记录（按 created_at 倒序），可以按数据集筛选。
    pub fn exports(
        &self,
        dataset: Option<DatasetId>,
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<ExportPage> {
        let limit = check_limit(limit, EXPORT_PAGE_DEFAULT, EXPORT_PAGE_MAX)?;
        let after: Option<TimeCursor> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let mut params: Vec<Sql> = Vec::new();
            let mut sql = format!("SELECT {EXPORT_COLUMNS} {EXPORT_FROM} WHERE 1");
            if let Some(d) = dataset {
                sql.push_str(" AND x.dataset_id = ?");
                params.push(Sql::from(d.to_string()));
            }
            if let Some(c) = &after {
                sql.push_str(" AND (x.created_at, x.export_id) < (?, ?)");
                params.push(Sql::from(c.created_at.clone()));
                params.push(Sql::from(c.id.clone()));
            }
            sql.push_str(" ORDER BY x.created_at DESC, x.export_id DESC LIMIT ?");
            params.push(Sql::Integer(i64::from(limit) + 1));
            let mut st = conn.prepare_cached(&sql)?;
            let mut rows = st.query(params_from_iter(params.iter()))?;
            let mut items = Vec::new();
            while let Some(r) = rows.next()? {
                items.push(export_view(r)?);
            }
            let next_cursor = if items.len() > limit as usize {
                items.truncate(limit as usize);
                let last = items.last().expect("non-empty");
                Some(cursor::encode(&TimeCursor {
                    created_at: last.created_at.to_rfc3339(),
                    id: last.export_id.to_string(),
                }))
            } else {
                None
            };
            Ok(ExportPage { items, next_cursor })
        })
    }

    pub fn export(&self, id: ExportId) -> QueryResult<Option<ExportRecordView>> {
        self.with(|conn| {
            let mut st = conn.prepare_cached(&format!(
                "SELECT {EXPORT_COLUMNS} {EXPORT_FROM} WHERE x.export_id = ?1"
            ))?;
            let mut rows = st.query([id.to_string()])?;
            match rows.next()? {
                Some(r) => Ok(Some(export_view(r)?)),
                None => Ok(None),
            }
        })
    }
}

/// 运行的内部键与快照。
pub(crate) fn run_keys(conn: &Connection, run: RunId) -> QueryResult<Option<(i64, i64)>> {
    Ok(conn
        .prepare_cached("SELECT rid, snapshot_id FROM compile_runs WHERE run_id = ?1")?
        .query_row([run.to_string()], |r| Ok((r.get(0)?, r.get(1)?)))
        .optional()?)
}

fn output_summary(r: &Row<'_>) -> QueryResult<OutputSummary> {
    let status =
        OutputStatus::parse(&r.get::<_, String>(4)?).ok_or_else(|| data_err("output status"))?;
    Ok(OutputSummary {
        asset_id: AssetId::parse(&r.get::<_, String>(1)?).map_err(data_err)?,
        purged: r.get(2)?,
        title: r.get(3)?,
        status,
        skip_reason: r
            .get::<_, Option<String>>(5)?
            .map(|s| SkipReason::parse(&s).ok_or_else(|| data_err("skip reason")))
            .transpose()?,
        patch: PatchState::parse(&r.get::<_, String>(6)?).ok_or_else(|| data_err("patch state"))?,
        warnings: OutputWarning::from_bits(r.get(7)?),
        text: r.get(8)?,
    })
}

const PATCH_COLUMNS: &str = "p.target_id, p.asset_id, a.title, b.body, p.note, p.base_fingerprint, \
     p.run_id, p.stale, p.updated_at";

fn patch_row(r: &Row<'_>) -> QueryResult<PatchView> {
    let title: Option<String> = r.get(2)?;
    Ok(PatchView {
        target_id: parse(&r.get::<_, String>(0)?, TargetId::parse)?,
        asset_id: AssetId::parse(&r.get::<_, String>(1)?).map_err(data_err)?,
        purged: title.is_none(),
        title: title.unwrap_or_default(),
        text: r.get(3)?,
        note: r.get(4)?,
        base_fingerprint: r.get(5)?,
        run_id: r
            .get::<_, Option<String>>(6)?
            .map(|s| parse(&s, RunId::parse))
            .transpose()?,
        stale: r.get(7)?,
        updated_at: ts(r, 8)?,
    })
}

pub(crate) fn patch_view(
    conn: &Connection,
    target: TargetId,
    asset: &AssetId,
) -> QueryResult<Option<PatchView>> {
    let mut st = conn.prepare_cached(&format!(
        "SELECT {PATCH_COLUMNS} FROM patches p LEFT JOIN assets a ON a.asset_id = p.asset_id
           JOIN blobs b ON b.hash = p.content_hash WHERE p.target_id = ?1 AND p.asset_id = ?2"
    ))?;
    let mut rows = st.query(params![target.to_string(), asset.as_str()])?;
    match rows.next()? {
        Some(r) => Ok(Some(patch_row(r)?)),
        None => Ok(None),
    }
}

const EXPORT_COLUMNS: &str = "x.export_id, x.dataset_id, d.name, x.target_id, t.name, r.build_id, b.seq, \
     b.label, x.run_id, x.params_json, x.path, x.status, x.job_id, x.exported, x.skipped, x.created_at, \
     x.finished_at";
const EXPORT_FROM: &str = "FROM exports x
       JOIN datasets d ON d.dataset_id = x.dataset_id
       JOIN dataset_targets t ON t.target_id = x.target_id
       JOIN compile_runs r ON r.run_id = x.run_id
       JOIN builds b ON b.build_id = r.build_id";

fn export_view(r: &Row<'_>) -> QueryResult<ExportRecordView> {
    Ok(ExportRecordView {
        export_id: parse(&r.get::<_, String>(0)?, ExportId::parse)?,
        dataset: DatasetRef {
            dataset_id: parse(&r.get::<_, String>(1)?, DatasetId::parse)?,
            name: r.get(2)?,
        },
        target: TargetRef {
            target_id: parse(&r.get::<_, String>(3)?, TargetId::parse)?,
            name: r.get(4)?,
        },
        build: BuildRef {
            build_id: parse(&r.get::<_, String>(5)?, BuildId::parse)?,
            seq: r.get::<_, i64>(6)? as u64,
            label: r.get(7)?,
        },
        run_id: parse(&r.get::<_, String>(8)?, RunId::parse)?,
        export: json_value(&r.get::<_, String>(9)?)?,
        path: r.get(10)?,
        status: RunStatus::parse(&r.get::<_, String>(11)?)
            .ok_or_else(|| data_err("export status"))?,
        job_id: r
            .get::<_, Option<String>>(12)?
            .map(|s| parse(&s, JobId::parse))
            .transpose()?,
        exported: r.get::<_, i64>(13)? as u64,
        skipped: r.get::<_, i64>(14)? as u64,
        created_at: ts(r, 15)?,
        finished_at: ts_opt(r, 16)?,
    })
}

/// patch_stale 问题打开时的快照（与 app 的 `PatchStaleSnapshot` 同一形状）。
#[derive(Deserialize)]
struct StaleSnapshot {
    dataset_id: DatasetId,
    dataset_name: String,
    target_name: String,
    run_id: RunId,
    build_id: BuildId,
    build_seq: u64,
}

/// patch_stale 问题的引用：优先读当前的值（运行为该目标最近一次对该资源产生非跳过产物的运行），对象被删除后用
/// 打开时的快照。
pub(crate) fn patch_stale_refs(
    conn: &Connection,
    subject: &str,
    ref_json: Option<&str>,
) -> QueryResult<(DatasetRef, TargetRef, PatchAssetRef, PatchRunRef)> {
    let (target, asset) = subject
        .split_once('/')
        .ok_or_else(|| data_err(format!("patch_stale subject {subject}")))?;
    let target_id = parse(target, TargetId::parse)?;
    let asset_id = AssetId::parse(asset).map_err(data_err)?;
    let snapshot: Option<StaleSnapshot> = ref_json
        .map(|s| serde_json::from_str(s).map_err(data_err))
        .transpose()?;
    let live: Option<(String, String, String)> = conn
        .prepare_cached(
            "SELECT d.dataset_id, d.name, t.name FROM dataset_targets t JOIN datasets d ON d.dataset_id = t.dataset_id
              WHERE t.target_id = ?1",
        )?
        .query_row([target], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .optional()?;
    let (dataset, target_name) = match (live, &snapshot) {
        (Some((id, name, t)), _) => (
            DatasetRef {
                dataset_id: parse(&id, DatasetId::parse)?,
                name,
            },
            t,
        ),
        (None, Some(s)) => (
            DatasetRef {
                dataset_id: s.dataset_id,
                name: s.dataset_name.clone(),
            },
            s.target_name.clone(),
        ),
        (None, None) => {
            return Err(data_err(format!(
                "patch_stale issue {subject} has no snapshot"
            )));
        }
    };
    let run = match (latest_run(conn, target, asset)?, &snapshot) {
        (Some(run), _) => run,
        (None, Some(s)) => PatchRunRef {
            run_id: s.run_id,
            build_id: s.build_id,
            build_seq: s.build_seq,
        },
        (None, None) => {
            return Err(data_err(format!(
                "patch_stale issue {subject} has no snapshot"
            )));
        }
    };
    let title: Option<String> = conn
        .prepare_cached("SELECT title FROM assets WHERE asset_id = ?1")?
        .query_row([asset], |r| r.get(0))
        .optional()?;
    Ok((
        dataset,
        TargetRef {
            target_id,
            name: target_name,
        },
        PatchAssetRef {
            asset_id,
            purged: title.is_none(),
            title: title.unwrap_or_default(),
        },
        run,
    ))
}
