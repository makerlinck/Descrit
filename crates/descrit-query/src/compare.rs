//! 构建与运行的对比（契约 `compareBuilds`、`listBuildMemberChanges`、`listOutputChanges`）。
//!
//! 两个快照的条目都按 asset_id 升序编号（seq），所以按 seq 顺序读出就是按 asset_id 有序：对比是两个有序流的
//! 归并，代价与条目数成正比。产物按最终文本比较：两边的指纹相同（都没有修补）或修补的文本 blob 相同时文本一定
//! 相同，只有键不同时才读出两边的文本比较。
//!
//! 归并的结果（变化项在两边快照中的位置与计数）缓存在进程内（[`DiffCache`]）：摘要与列表的每一页都从它得出，
//! 列表页不必每次从头归并（变化很少时凑够一页要扫到末尾）。

use std::cmp::Ordering;
use std::sync::{Arc, Mutex};

use descrit_domain::{AssetId, BuildId, RunId};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};

use crate::datasets::{BuildRef, check_limit};
use crate::{Queries, QueryError, QueryResult, cursor, data_err};

pub const CHANGE_PAGE_DEFAULT: u32 = 200;
pub const CHANGE_PAGE_MAX: u32 = 500;

/// 契约 `CompareSummary.members`。
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct MemberCounts {
    pub added: u64,
    pub removed: u64,
    pub revised: u64,
    pub unchanged: u64,
}

/// 契约 `TargetCompare`。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TargetCompare {
    pub target_id: descrit_domain::TargetId,
    pub target_name: String,
    pub run_id: RunId,
    pub against_run_id: RunId,
    pub added: u64,
    pub removed: u64,
    pub changed: u64,
    pub unchanged: u64,
    pub patch_stale: u64,
}

/// 契约 `CompareSummary`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct CompareSummary {
    pub build_id: BuildId,
    pub against: BuildRef,
    pub members: MemberCounts,
    pub targets: Vec<TargetCompare>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemberChangeKind {
    Added,
    Removed,
    Revised,
}

impl MemberChangeKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "added" => Some(Self::Added),
            "removed" => Some(Self::Removed),
            "revised" => Some(Self::Revised),
            _ => None,
        }
    }
}

/// 契约 `MemberChange`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemberChange {
    pub asset_id: AssetId,
    pub title: String,
    pub purged: bool,
    pub change: MemberChangeKind,
    pub revision: Option<u64>,
    pub against_revision: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct MemberChangePage {
    pub items: Vec<MemberChange>,
    pub next_cursor: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OutputChangeKind {
    Added,
    Removed,
    Changed,
}

impl OutputChangeKind {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "added" => Some(Self::Added),
            "removed" => Some(Self::Removed),
            "changed" => Some(Self::Changed),
            _ => None,
        }
    }
}

/// 契约 `OutputChange`。
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputChange {
    pub asset_id: AssetId,
    pub title: String,
    pub purged: bool,
    pub change: OutputChangeKind,
    pub text: Option<String>,
    pub against_text: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OutputChangePage {
    pub items: Vec<OutputChange>,
    pub next_cursor: Option<String>,
}

/// 一个构建的对比所需信息。
struct BuildInfo {
    id: String,
    dataset: String,
    seq: u64,
    label: Option<String>,
    snapshot: i64,
}

fn build_info(conn: &Connection, id: &str) -> QueryResult<Option<BuildInfo>> {
    Ok(conn
        .prepare_cached(
            "SELECT build_id, dataset_id, seq, label, snapshot_id FROM builds WHERE build_id = ?1",
        )?
        .query_row([id], |r| {
            Ok(BuildInfo {
                id: r.get(0)?,
                dataset: r.get(1)?,
                seq: r.get::<_, i64>(2)? as u64,
                label: r.get(3)?,
                snapshot: r.get(4)?,
            })
        })
        .optional()?)
}

/// 本构建与对比的构建：against 默认为同一数据集中 seq 更小的最近一个；没有时 409，属于其它数据集或等于本构建
/// 时 400，不存在时 404。本构建不存在时为 None。
fn builds(
    conn: &Connection,
    build: BuildId,
    against: Option<BuildId>,
) -> QueryResult<Option<(BuildInfo, BuildInfo)>> {
    let Some(this) = build_info(conn, &build.to_string())? else {
        return Ok(None);
    };
    let other = match against {
        Some(a) => {
            let other = build_info(conn, &a.to_string())?
                .ok_or_else(|| QueryError::NotFound(format!("build {a}")))?;
            if other.dataset != this.dataset || other.id == this.id {
                return Err(QueryError::Invalid(
                    "against must be another build of the same dataset".into(),
                ));
            }
            other
        }
        None => {
            let id: Option<String> = conn
                .prepare_cached(
                    "SELECT build_id FROM builds WHERE dataset_id = ?1 AND seq < ?2 ORDER BY seq DESC LIMIT 1",
                )?
                .query_row(params![this.dataset, this.seq as i64], |r| r.get(0))
                .optional()?;
            let id = id.ok_or_else(|| {
                QueryError::Conflict(format!(
                    "build {build} has no earlier build to compare with"
                ))
            })?;
            build_info(conn, &id)?.ok_or_else(|| data_err("build vanished"))?
        }
    };
    Ok(Some((this, other)))
}

/// 快照中第一个 asset_id 大于 `after` 的条目的 seq（没有时为快照的末尾）。
fn start_seq(conn: &Connection, snapshot: i64, after: &str) -> QueryResult<i64> {
    let seq: Option<i64> = conn
        .prepare_cached(
            "SELECT MIN(seq) FROM snapshot_entries WHERE snapshot_id = ?1 AND asset_id > ?2",
        )?
        .query_row(params![snapshot, after], |r| r.get(0))?;
    Ok(seq.unwrap_or(i64::MAX))
}

/// 两个有序流的归并：对每个 asset_id 调用 `f(left, right)`。
fn merge<A, B>(
    mut left: impl Iterator<Item = QueryResult<(String, A)>>,
    mut right: impl Iterator<Item = QueryResult<(String, B)>>,
    mut f: impl FnMut(Option<&A>, Option<&B>) -> QueryResult<()>,
) -> QueryResult<()> {
    let mut l = left.next().transpose()?;
    let mut r = right.next().transpose()?;
    loop {
        match (&l, &r) {
            (None, None) => return Ok(()),
            (Some((_, x)), None) => {
                f(Some(x), None)?;
                l = left.next().transpose()?;
            }
            (None, Some((_, y))) => {
                f(None, Some(y))?;
                r = right.next().transpose()?;
            }
            (Some((a, x)), Some((b, y))) => match a.cmp(b) {
                Ordering::Less => {
                    f(Some(x), None)?;
                    l = left.next().transpose()?;
                }
                Ordering::Greater => {
                    f(None, Some(y))?;
                    r = right.next().transpose()?;
                }
                Ordering::Equal => {
                    f(Some(x), Some(y))?;
                    l = left.next().transpose()?;
                    r = right.next().transpose()?;
                }
            },
        }
    }
}

/// 一项变化：两边快照中的位置（seq）与类型。按 asset_id 升序排列（两边的 seq 都随之递增）。
#[derive(Clone, Copy, Debug)]
struct Change<K> {
    this: Option<u32>,
    other: Option<u32>,
    kind: K,
}

/// 两个构建的成员对比。
#[derive(Debug)]
struct MemberDiff {
    counts: MemberCounts,
    changes: Vec<Change<MemberChangeKind>>,
}

#[derive(Debug, Default, Clone, Copy)]
struct OutputCounts {
    added: u64,
    removed: u64,
    changed: u64,
    unchanged: u64,
}

/// 两次运行的产物对比。
#[derive(Debug)]
struct OutputDiff {
    counts: OutputCounts,
    changes: Vec<Change<OutputChangeKind>>,
}

/// 每种对比缓存最近使用的几对。
const CACHED_PAIRS: usize = 4;

/// 成员对比的键：两个构建（快照冻结后不变，构建的 ID 不复用）。
type MemberKey = (String, String);
/// 产物对比的键：两次运行与它们的 revision（产物每次改变都在同一事务中递增，运行的 ID 不复用）。
type OutputKey = (String, i64, String, i64);

/// 对比结果的缓存（进程内）。对比要归并两边的全部条目，与条目数成正比（10 万成员约 50–200 ms）；结果只存变化项
/// 在两边快照中的位置，摘要与列表的每一页都从它得出，标题、purged 与文本按页读取（资源被清除后 purged 变化，不在
/// 缓存中）。
#[derive(Default)]
pub(crate) struct DiffCache {
    members: Mutex<Vec<(MemberKey, Arc<MemberDiff>)>>,
    outputs: Mutex<Vec<(OutputKey, Arc<OutputDiff>)>>,
}

fn cached<K: PartialEq + Clone, V>(
    slot: &Mutex<Vec<(K, Arc<V>)>>,
    key: &K,
    compute: impl FnOnce() -> QueryResult<V>,
) -> QueryResult<Arc<V>> {
    let lock = || slot.lock().unwrap_or_else(|p| p.into_inner());
    {
        let mut s = lock();
        if let Some(i) = s.iter().position(|(k, _)| k == key) {
            let hit = s.remove(i);
            let v = hit.1.clone();
            s.push(hit);
            return Ok(v);
        }
    }
    let v = Arc::new(compute()?);
    let mut s = lock();
    s.retain(|(k, _)| k != key);
    s.push((key.clone(), v.clone()));
    if s.len() > CACHED_PAIRS {
        s.remove(0);
    }
    Ok(v)
}

/// 一个快照条目：(seq, revision)。
type Member = (u32, u64);

fn member_row(r: &Row<'_>) -> rusqlite::Result<(String, Member)> {
    Ok((r.get(0)?, (r.get(1)?, r.get::<_, i64>(2)? as u64)))
}

const MEMBERS: &str =
    "SELECT asset_id, seq, revision FROM snapshot_entries WHERE snapshot_id = ?1 ORDER BY seq";

fn member_diff(conn: &Connection, this: i64, other: i64) -> QueryResult<MemberDiff> {
    let mut counts = MemberCounts::default();
    let mut changes = Vec::new();
    let mut a = conn.prepare(MEMBERS)?;
    let mut b = conn.prepare(MEMBERS)?;
    let left = a
        .query_map([this], member_row)?
        .map(|r| r.map_err(QueryError::from));
    let right = b
        .query_map([other], member_row)?
        .map(|r| r.map_err(QueryError::from));
    merge(left, right, |x, y| {
        let kind = match (x, y) {
            (Some(_), None) => {
                counts.added += 1;
                MemberChangeKind::Added
            }
            (None, Some(_)) => {
                counts.removed += 1;
                MemberChangeKind::Removed
            }
            (Some(p), Some(q)) if p.1 != q.1 => {
                counts.revised += 1;
                MemberChangeKind::Revised
            }
            _ => {
                counts.unchanged += 1;
                return Ok(());
            }
        };
        changes.push(Change {
            this: x.map(|m| m.0),
            other: y.map(|m| m.0),
            kind,
        });
        Ok(())
    })?;
    Ok(MemberDiff { counts, changes })
}

/// 产物的最终文本的键：patched 为修补的 blob，其余为指纹（文本在缓存中）；没有文本（跳过、未处理）时为 None。
#[derive(Clone, Debug, PartialEq, Eq)]
enum TextKey {
    Patch(String),
    Compiled(String),
}

fn text_key(
    status: Option<&str>,
    fingerprint: Option<String>,
    patch_hash: Option<String>,
) -> Option<TextKey> {
    match status {
        Some("patched") => patch_hash.map(TextKey::Patch),
        Some("ok") => fingerprint.map(TextKey::Compiled),
        _ => None,
    }
}

/// (seq, 文本的键)
type Produced = (u32, Option<TextKey>);

fn produced_row(r: &Row<'_>) -> rusqlite::Result<(String, Produced)> {
    let status: Option<String> = r.get(2)?;
    Ok((
        r.get(0)?,
        (r.get(1)?, text_key(status.as_deref(), r.get(3)?, r.get(4)?)),
    ))
}

const PRODUCED: &str = "SELECT e.asset_id, e.seq, o.status, o.input_fingerprint, o.patch_hash
                          FROM snapshot_entries e LEFT JOIN outputs o ON o.run = ?1 AND o.seq = e.seq
                         WHERE e.snapshot_id = ?2 ORDER BY e.seq";

fn text_of(conn: &Connection, key: &TextKey) -> QueryResult<Option<String>> {
    Ok(match key {
        TextKey::Patch(h) => conn
            .prepare_cached("SELECT body FROM blobs WHERE hash = ?1")?
            .query_row([h], |r| r.get(0))
            .optional()?,
        TextKey::Compiled(fp) => conn
            .prepare_cached("SELECT text FROM output_cache WHERE input_fingerprint = ?1")?
            .query_row([fp], |r| r.get::<_, Option<String>>(0))
            .optional()?
            .flatten(),
    })
}

/// 两边都有文本时是否相同（键相同时不读文本）。
fn same_text(conn: &Connection, a: &TextKey, b: &TextKey) -> QueryResult<bool> {
    if a == b {
        return Ok(true);
    }
    Ok(text_of(conn, a)? == text_of(conn, b)?)
}

fn title(conn: &Connection, asset: &str, purged: bool) -> QueryResult<String> {
    if purged {
        return Ok(String::new());
    }
    Ok(conn
        .prepare_cached("SELECT title FROM assets WHERE asset_id = ?1")?
        .query_row([asset], |r| r.get::<_, String>(0))
        .optional()?
        .unwrap_or_default())
}

/// 一次运行：(rid, snapshot, target_id, revision)。
struct RunInfo {
    id: String,
    rid: i64,
    snapshot: i64,
    target: String,
    revision: i64,
}

fn run_info(conn: &Connection, run: &str) -> QueryResult<Option<RunInfo>> {
    Ok(conn
        .prepare_cached(
            "SELECT rid, snapshot_id, target_id, revision FROM compile_runs WHERE run_id = ?1",
        )?
        .query_row([run], |r| {
            Ok(RunInfo {
                id: run.to_string(),
                rid: r.get(0)?,
                snapshot: r.get(1)?,
                target: r.get(2)?,
                revision: r.get(3)?,
            })
        })
        .optional()?)
}

/// 两次运行的产物：至少一边有文本的资源按文本比较（键相同时不读文本）。
fn output_diff(conn: &Connection, this: &RunInfo, other: &RunInfo) -> QueryResult<OutputDiff> {
    let mut counts = OutputCounts::default();
    let mut changes = Vec::new();
    let mut a = conn.prepare(PRODUCED)?;
    let mut b = conn.prepare(PRODUCED)?;
    let left = a
        .query_map(params![this.rid, this.snapshot], produced_row)?
        .map(|r| r.map_err(QueryError::from));
    let right = b
        .query_map(params![other.rid, other.snapshot], produced_row)?
        .map(|r| r.map_err(QueryError::from));
    merge(left, right, |x, y| {
        let kind = match (x.and_then(|p| p.1.as_ref()), y.and_then(|p| p.1.as_ref())) {
            (Some(_), None) => {
                counts.added += 1;
                OutputChangeKind::Added
            }
            (None, Some(_)) => {
                counts.removed += 1;
                OutputChangeKind::Removed
            }
            (Some(p), Some(q)) if same_text(conn, p, q)? => {
                counts.unchanged += 1;
                return Ok(());
            }
            (Some(_), Some(_)) => {
                counts.changed += 1;
                OutputChangeKind::Changed
            }
            (None, None) => return Ok(()),
        };
        changes.push(Change {
            this: x.map(|p| p.0),
            other: y.map(|p| p.0),
            kind,
        });
        Ok(())
    })?;
    Ok(OutputDiff { counts, changes })
}

/// 游标之后的第一项变化的下标：变化按 asset_id 升序，两边的 seq 都随之递增。
fn page_start<K>(
    conn: &Connection,
    changes: &[Change<K>],
    snapshots: (i64, i64),
    after: Option<&str>,
) -> QueryResult<usize> {
    let Some(after) = after else {
        return Ok(0);
    };
    let a = start_seq(conn, snapshots.0, after)?;
    let b = start_seq(conn, snapshots.1, after)?;
    Ok(changes.partition_point(|c| match (c.this, c.other) {
        (Some(s), _) => i64::from(s) < a,
        (None, Some(s)) => i64::from(s) < b,
        (None, None) => true,
    }))
}

/// 一页变化：从游标之后、按类型筛选，取 `limit` 项（多取一项判断是否还有下一页）。
fn page<K: Copy + PartialEq>(
    conn: &Connection,
    changes: &[Change<K>],
    snapshots: (i64, i64),
    kinds: &[K],
    limit: u32,
    after: Option<&str>,
) -> QueryResult<(Vec<Change<K>>, bool)> {
    let start = page_start(conn, changes, snapshots, after)?;
    let mut picked: Vec<Change<K>> = changes[start..]
        .iter()
        .filter(|c| kinds.is_empty() || kinds.contains(&c.kind))
        .take(limit as usize + 1)
        .copied()
        .collect();
    let more = picked.len() > limit as usize;
    picked.truncate(limit as usize);
    Ok((picked, more))
}

/// 快照条目：(asset_id, revision, purged)。
fn entry(conn: &Connection, snapshot: i64, seq: u32) -> QueryResult<(String, u64, bool)> {
    conn.prepare_cached(
        "SELECT asset_id, revision, purged FROM snapshot_entries WHERE snapshot_id = ?1 AND seq = ?2",
    )?
    .query_row(params![snapshot, seq], |r| {
        Ok((r.get(0)?, r.get::<_, i64>(1)? as u64, r.get(2)?))
    })
    .optional()?
    .ok_or_else(|| data_err(format!("snapshot {snapshot} has no entry {seq}")))
}

/// 一次运行中一个条目的产物：(asset_id, purged, 文本的键)。
fn produced(
    conn: &Connection,
    run: &RunInfo,
    seq: u32,
) -> QueryResult<(String, bool, Option<TextKey>)> {
    conn.prepare_cached(
        "SELECT e.asset_id, e.purged, o.status, o.input_fingerprint, o.patch_hash
           FROM snapshot_entries e LEFT JOIN outputs o ON o.run = ?1 AND o.seq = e.seq
          WHERE e.snapshot_id = ?2 AND e.seq = ?3",
    )?
    .query_row(params![run.rid, run.snapshot, seq], |r| {
        let status: Option<String> = r.get(2)?;
        Ok((
            r.get(0)?,
            r.get(1)?,
            text_key(status.as_deref(), r.get(3)?, r.get(4)?),
        ))
    })
    .optional()?
    .ok_or_else(|| data_err(format!("snapshot {} has no entry {seq}", run.snapshot)))
}

impl Queries {
    fn member_diff(
        &self,
        conn: &Connection,
        this: &BuildInfo,
        other: &BuildInfo,
    ) -> QueryResult<Arc<MemberDiff>> {
        cached(
            &self.diffs.members,
            &(this.id.clone(), other.id.clone()),
            || member_diff(conn, this.snapshot, other.snapshot),
        )
    }

    fn output_diff(
        &self,
        conn: &Connection,
        this: &RunInfo,
        other: &RunInfo,
    ) -> QueryResult<Arc<OutputDiff>> {
        let key = (
            this.id.clone(),
            this.revision,
            other.id.clone(),
            other.revision,
        );
        cached(&self.diffs.outputs, &key, || output_diff(conn, this, other))
    }

    /// 与另一个构建的对比摘要；本构建不存在时为 None。
    pub fn compare_builds(
        &self,
        build: BuildId,
        against: Option<BuildId>,
    ) -> QueryResult<Option<CompareSummary>> {
        self.with(|conn| {
            let Some((this, other)) = builds(conn, build, against)? else {
                return Ok(None);
            };
            let members = self.member_diff(conn, &this, &other)?.counts.clone();
            // 两个构建中都有运行的目标
            let mut st = conn.prepare_cached(
                "SELECT r.target_id, t.name, r.run_id, o.run_id FROM compile_runs r
                   JOIN compile_runs o ON o.build_id = ?2 AND o.target_id = r.target_id
                   JOIN dataset_targets t ON t.target_id = r.target_id
                  WHERE r.build_id = ?1 ORDER BY t.name, r.target_id",
            )?;
            let pairs: Vec<(String, String, String, String)> = st
                .query_map(params![this.id, other.id], |r| {
                    Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
                })?
                .collect::<rusqlite::Result<_>>()?;
            let mut targets = Vec::with_capacity(pairs.len());
            for (target, name, run, other_run) in pairs {
                let a = run_info(conn, &run)?.ok_or_else(|| data_err("run vanished"))?;
                let b = run_info(conn, &other_run)?.ok_or_else(|| data_err("run vanished"))?;
                let c = self.output_diff(conn, &a, &b)?.counts;
                targets.push(TargetCompare {
                    target_id: descrit_domain::TargetId::parse(&target).map_err(data_err)?,
                    target_name: name,
                    run_id: RunId::parse(&run).map_err(data_err)?,
                    against_run_id: RunId::parse(&other_run).map_err(data_err)?,
                    added: c.added,
                    removed: c.removed,
                    changed: c.changed,
                    unchanged: c.unchanged,
                    patch_stale: conn
                        .prepare_cached(
                            "SELECT COUNT(*) FROM outputs WHERE run = ?1 AND patch = 'stale'",
                        )?
                        .query_row([a.rid], |r| r.get::<_, i64>(0))?
                        as u64,
                });
            }
            Ok(Some(CompareSummary {
                build_id: build,
                against: BuildRef {
                    build_id: BuildId::parse(&other.id).map_err(data_err)?,
                    seq: other.seq,
                    label: other.label,
                },
                members,
                targets,
            }))
        })
    }

    /// 对比的成员变化（按 asset_id 升序）；本构建不存在时为 None。
    pub fn build_member_changes(
        &self,
        build: BuildId,
        against: Option<BuildId>,
        kinds: &[MemberChangeKind],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<MemberChangePage>> {
        let limit = check_limit(limit, CHANGE_PAGE_DEFAULT, CHANGE_PAGE_MAX)?;
        let after: Option<String> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let Some((this, other)) = builds(conn, build, against)? else {
                return Ok(None);
            };
            let diff = self.member_diff(conn, &this, &other)?;
            let (picked, more) = page(
                conn,
                &diff.changes,
                (this.snapshot, other.snapshot),
                kinds,
                limit,
                after.as_deref(),
            )?;
            let mut items = Vec::with_capacity(picked.len());
            for c in picked {
                let x = c.this.map(|s| entry(conn, this.snapshot, s)).transpose()?;
                let y = c
                    .other
                    .map(|s| entry(conn, other.snapshot, s))
                    .transpose()?;
                let (asset, _, purged) = x
                    .as_ref()
                    .or(y.as_ref())
                    .ok_or_else(|| data_err("empty change"))?;
                items.push(MemberChange {
                    asset_id: AssetId::parse(asset).map_err(data_err)?,
                    title: title(conn, asset, *purged)?,
                    purged: *purged,
                    change: c.kind,
                    revision: x.as_ref().map(|m| m.1),
                    against_revision: y.as_ref().map(|m| m.1),
                });
            }
            let next_cursor = more
                .then(|| cursor::encode(&items.last().expect("non-empty").asset_id.to_string()));
            Ok(Some(MemberChangePage { items, next_cursor }))
        })
    }

    /// 两次运行的产物变化（按 asset_id 升序）；本运行不存在时为 None。against 不是同一目标的另一次运行时 400，
    /// 不存在时 404。
    pub fn output_changes(
        &self,
        run: RunId,
        against: RunId,
        kinds: &[OutputChangeKind],
        limit: Option<u32>,
        cursor_str: Option<&str>,
    ) -> QueryResult<Option<OutputChangePage>> {
        let limit = check_limit(limit, CHANGE_PAGE_DEFAULT, CHANGE_PAGE_MAX)?;
        let after: Option<String> = cursor_str.map(cursor::decode).transpose()?;
        self.with(|conn| {
            let Some(this) = run_info(conn, &run.to_string())? else {
                return Ok(None);
            };
            let other = run_info(conn, &against.to_string())?
                .ok_or_else(|| QueryError::NotFound(format!("run {against}")))?;
            if other.target != this.target || other.rid == this.rid {
                return Err(QueryError::Invalid(
                    "against must be another run of the same target".into(),
                ));
            }
            let diff = self.output_diff(conn, &this, &other)?;
            let (picked, more) = page(
                conn,
                &diff.changes,
                (this.snapshot, other.snapshot),
                kinds,
                limit,
                after.as_deref(),
            )?;
            let mut items = Vec::with_capacity(picked.len());
            for c in picked {
                let x = c.this.map(|s| produced(conn, &this, s)).transpose()?;
                let y = c.other.map(|s| produced(conn, &other, s)).transpose()?;
                let x_text = x.as_ref().and_then(|p| p.2.as_ref());
                let (asset, purged) = match (&x, &y) {
                    (Some(p), _) if x_text.is_some() => (&p.0, p.1),
                    (_, Some(q)) => (&q.0, q.1),
                    (Some(p), None) => (&p.0, p.1),
                    (None, None) => return Err(data_err("empty change")),
                };
                items.push(OutputChange {
                    asset_id: AssetId::parse(asset).map_err(data_err)?,
                    title: title(conn, asset, purged)?,
                    purged,
                    change: c.kind,
                    text: x_text.map(|k| text_of(conn, k)).transpose()?.flatten(),
                    against_text: y
                        .as_ref()
                        .and_then(|q| q.2.as_ref())
                        .map(|k| text_of(conn, k))
                        .transpose()?
                        .flatten(),
                });
            }
            let next_cursor = more
                .then(|| cursor::encode(&items.last().expect("non-empty").asset_id.to_string()));
            Ok(Some(OutputChangePage { items, next_cursor }))
        })
    }
}
