//! 端口（M3）：profile 与版本、数据集与成员、目标、快照与构建、运行与产物、输出缓存、修补、导出记录，以及编译
//! 读取的词表。是 [`crate::Tx`] 的一部分（`Tx: DatasetTx`），按同一个事务句柄调用。
//!
//! 删除（数据集、目标、构建、修补）由存储层一并删除下属的行并回收不再被引用的 blob；blob 的引用范围为基准、
//! 修订、快照条目、修补的产物与修补（编译产物的文本直接存在输出缓存的行里，不进 blob）。

use std::collections::BTreeSet;
use std::io::{self, Write};
use std::path::Path;

use descrit_domain::compile::{Bindings, SkipReason, VocabularyRows};
use descrit_domain::{
    AssetId, BuildId, DatasetId, DatasetStatus, ExportId, ExportSpec, JobId, MediaType,
    OutputStatus, OutputTally, PatchState, ProfileId, ReviewState, RunId, RunStats, RunStatus,
    TargetId, Timestamp, VocabularyId,
};

use crate::StoreResult;

/// profile（存储行）。名称不在版本化的配置里。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileRecord {
    pub id: ProfileId,
    pub name: String,
    pub current_version: u32,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// profile 的一个不可变版本。`config_json` 为补全默认值后的规范 JSON。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProfileVersionRecord {
    pub profile: ProfileId,
    pub version: u32,
    pub config_json: String,
    pub config_hash: String,
    pub created_at: Timestamp,
}

/// 数据集（存储行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DatasetRecord {
    pub id: DatasetId,
    pub name: String,
    pub description: Option<String>,
    pub status: DatasetStatus,
    /// 下一个构建的 seq（递增、不复用）
    pub next_build_seq: u64,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 数据集的目标（存储行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TargetRecord {
    pub id: TargetId,
    pub dataset: DatasetId,
    pub name: String,
    pub profile: ProfileId,
    /// None 表示跟随最新版本
    pub profile_version: Option<u32>,
    pub bindings: Bindings,
    pub export: ExportSpec,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// 快照的内部键（快照不对外暴露 ID）。
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SnapshotId(pub i64);

/// 构建（存储行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BuildRecord {
    pub id: BuildId,
    pub dataset: DatasetId,
    pub seq: u64,
    pub label: Option<String>,
    pub note: Option<String>,
    pub snapshot: SnapshotId,
    pub created_at: Timestamp,
}

/// 快照条目：冻结的修订（资源被清除后保留，`purged` 为 true）。`seq` 为快照内按 asset_id 升序的位置。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotEntry {
    pub seq: u64,
    pub asset_id: AssetId,
    pub revision: u64,
    pub content_hash: String,
    pub review_state: ReviewState,
    pub purged: bool,
}

/// 编译运行（存储行）。
#[derive(Clone, Debug, PartialEq)]
pub struct RunRecord {
    pub id: RunId,
    pub build: BuildId,
    pub target: TargetId,
    pub job: Option<JobId>,
    pub snapshot: SnapshotId,
    pub profile: ProfileId,
    pub profile_version: u32,
    /// 本次使用的绑定（只含该版本声明的参数）
    pub bindings: Bindings,
    pub compiler_version: String,
    pub resolved_seed: Option<String>,
    pub force: bool,
    pub status: RunStatus,
    pub stats: RunStats,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// 输出缓存的一行（按输入指纹）。`text` 为编译得到的文本（跳过时为 None）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CacheEntry {
    pub fingerprint: String,
    pub skip_reason: Option<SkipReason>,
    pub text: Option<String>,
    /// 紧凑追踪（`descrit_domain::compile::Trace` 的 JSON）
    pub trace_json: String,
    /// 警告的位（`OutputWarning::to_bits`）
    pub warnings: u8,
    pub created_at: Timestamp,
}

/// 一个运行中一个资源的产物（存储行）。最终文本为修补（`patch_hash`，只在 patched 时有值）或缓存中的编译结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OutputRecord {
    pub run: RunId,
    pub seq: u64,
    pub fingerprint: String,
    pub status: OutputStatus,
    pub skip_reason: Option<SkipReason>,
    pub warnings: u8,
    pub patch: PatchState,
    pub patch_hash: Option<String>,
    pub cache_hit: bool,
}

impl OutputRecord {
    pub fn tally(&self) -> OutputTally {
        OutputTally {
            status: self.status,
            skip_reason: self.skip_reason,
            patch: self.patch,
            cache_hit: self.cache_hit,
            warnings: self.warnings,
        }
    }
}

/// 目标上一个资源的修补（存储行）。`stale` 为 patch_stale 的条件，由用例维护。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PatchRecord {
    pub target: TargetId,
    pub asset: AssetId,
    /// 写入或 rebase 时所基于的运行；运行被删除后为 None
    pub run: Option<RunId>,
    /// 基线运行所属构建的 seq（运行被删除后仍保留）：修补只应用于所属构建 seq 不小于它的运行（§8.1 第 20 条）
    pub base_seq: u64,
    pub base_fingerprint: String,
    pub content_hash: String,
    pub note: Option<String>,
    pub stale: bool,
    pub updated_at: Timestamp,
}

/// 导出记录（存储行）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportRecord {
    pub id: ExportId,
    pub run: RunId,
    pub target: TargetId,
    pub dataset: DatasetId,
    pub job: Option<JobId>,
    pub spec: ExportSpec,
    /// 服务器上的绝对路径（解析符号链接之后）
    pub path: String,
    pub status: RunStatus,
    pub exported: u64,
    pub skipped: u64,
    pub created_at: Timestamp,
    pub finished_at: Option<Timestamp>,
}

/// 一个要导出的产物（ok 与 patched，按快照顺序）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExportCandidate {
    pub seq: u64,
    pub asset_id: AssetId,
    /// 资源已被清除（导出时跳过）
    pub purged: bool,
    /// 资源的媒体格式（已清除时为 None）
    pub media: Option<MediaType>,
    /// 资源标题（已清除时为空串）
    pub title: String,
    /// 最终文本
    pub text: String,
}

/// 「最近一次编译了该资源的运行」中的产物：该目标创建得最晚、对该资源产生了非跳过产物的运行。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LatestOutput {
    pub run: RunId,
    /// 运行所属构建的 seq
    pub build_seq: u64,
    pub fingerprint: String,
}

/// 构建、目标或数据集被删除时，随之删除或改变了 `run` 的修补的主题（用于问题的重新判断）。
pub type PatchSubjects = Vec<(TargetId, AssetId)>;

pub trait DatasetTx {
    // ---------- profile ----------
    fn profile(&mut self, id: ProfileId) -> StoreResult<Option<ProfileRecord>>;
    fn profile_named(&mut self, name: &str) -> StoreResult<Option<ProfileRecord>>;
    /// 名称重复为存储错误（UNIQUE），调用方先检查。
    fn insert_profile(&mut self, p: &ProfileRecord) -> StoreResult<()>;
    /// 按 ID 更新名称、当前版本与修改时间。
    fn update_profile(&mut self, p: &ProfileRecord) -> StoreResult<()>;
    /// 连同全部版本删除；仍被目标或运行引用时为存储错误（外键），调用方先检查。
    fn delete_profile(&mut self, id: ProfileId) -> StoreResult<()>;
    fn profile_version(
        &mut self,
        id: ProfileId,
        version: u32,
    ) -> StoreResult<Option<ProfileVersionRecord>>;
    fn insert_profile_version(&mut self, v: &ProfileVersionRecord) -> StoreResult<()>;
    /// 引用该 profile 的一个目标与一个运行（都没有时为 None）。
    fn profile_users(&mut self, id: ProfileId) -> StoreResult<(Option<TargetId>, Option<RunId>)>;
    /// 引用该 profile 的目标所属的数据集（去重）。
    fn profile_datasets(&mut self, id: ProfileId) -> StoreResult<Vec<DatasetId>>;

    // ---------- 数据集与成员 ----------
    fn dataset(&mut self, id: DatasetId) -> StoreResult<Option<DatasetRecord>>;
    fn dataset_named(&mut self, name: &str) -> StoreResult<Option<DatasetRecord>>;
    fn insert_dataset(&mut self, d: &DatasetRecord) -> StoreResult<()>;
    /// 按 ID 更新名称、说明、状态、next_build_seq 与修改时间。
    fn update_dataset(&mut self, d: &DatasetRecord) -> StoreResult<()>;
    /// 删除数据集及其成员、目标、构建（快照）、运行、产物、修补与导出记录，回收不再被引用的 blob。返回被删除的
    /// 修补的主题。
    fn delete_dataset(&mut self, id: DatasetId) -> StoreResult<PatchSubjects>;
    /// 成员数（含回收站中的）。
    fn dataset_member_count(&mut self, id: DatasetId) -> StoreResult<u64>;
    /// 加入成员（资源必须存在；已是成员的忽略），返回新加入的数量。
    fn add_dataset_members(
        &mut self,
        id: DatasetId,
        assets: &[AssetId],
        at: Timestamp,
    ) -> StoreResult<u64>;
    /// 返回实际移除的数量。
    fn remove_dataset_members(&mut self, id: DatasetId, assets: &[AssetId]) -> StoreResult<u64>;
    /// status = active 的成员，按 asset_id 升序。
    fn dataset_active_members(&mut self, id: DatasetId) -> StoreResult<Vec<AssetId>>;
    /// 含有这些资源中任一个作为成员的数据集（去重）。
    fn datasets_of(&mut self, assets: &[AssetId]) -> StoreResult<Vec<DatasetId>>;
    /// 快照中含有该资源的数据集（去重；资源被清除时它们的构建的 purged_count 变化）。
    fn snapshot_datasets(&mut self, asset: &AssetId) -> StoreResult<Vec<DatasetId>>;
    /// 全部 active 资源，按 asset_id 升序（dev-seed 用）。
    fn active_asset_ids(&mut self) -> StoreResult<Vec<AssetId>>;
    /// 有 queued / running 的编译运行或导出（范围：数据集；给出目标或构建时只看它们的）。
    fn dataset_busy(
        &mut self,
        id: DatasetId,
        target: Option<TargetId>,
        build: Option<BuildId>,
    ) -> StoreResult<bool>;

    // ---------- 目标 ----------
    fn target(&mut self, id: TargetId) -> StoreResult<Option<TargetRecord>>;
    /// 数据集的全部目标，按名称升序。
    fn targets_of(&mut self, dataset: DatasetId) -> StoreResult<Vec<TargetRecord>>;
    fn target_named(&mut self, dataset: DatasetId, name: &str)
    -> StoreResult<Option<TargetRecord>>;
    fn insert_target(&mut self, t: &TargetRecord) -> StoreResult<()>;
    /// 按 ID 更新名称、profile、版本、绑定、导出设置与修改时间。
    fn update_target(&mut self, t: &TargetRecord) -> StoreResult<()>;
    /// 删除目标及其运行、产物、修补与导出记录，回收 blob。返回被删除的修补的主题。
    fn delete_target(&mut self, id: TargetId) -> StoreResult<PatchSubjects>;

    // ---------- 快照与构建 ----------
    /// 冻结快照：数据集中 active 成员的当前修订、content_hash 与审核状态，按 asset_id 升序。返回快照与条目数。
    fn freeze_snapshot(
        &mut self,
        dataset: DatasetId,
        at: Timestamp,
    ) -> StoreResult<(SnapshotId, u64)>;
    fn insert_build(&mut self, b: &BuildRecord) -> StoreResult<()>;
    fn build(&mut self, id: BuildId) -> StoreResult<Option<BuildRecord>>;
    /// 按 ID 更新标签与备注。
    fn update_build(&mut self, b: &BuildRecord) -> StoreResult<()>;
    /// 删除构建及其快照、运行、产物与导出记录，回收 blob；修补保留，`run` 指向被删除的运行时改为 None。返回
    /// 这些运行的目标上全部修补的主题（最近的运行可能变化）。
    fn delete_build(&mut self, id: BuildId) -> StoreResult<PatchSubjects>;
    fn snapshot_entry(
        &mut self,
        snapshot: SnapshotId,
        asset: &AssetId,
    ) -> StoreResult<Option<SnapshotEntry>>;
    /// 快照中位置为 `seq` 的条目。
    fn snapshot_entry_at(
        &mut self,
        snapshot: SnapshotId,
        seq: u64,
    ) -> StoreResult<Option<SnapshotEntry>>;
    /// 快照的全部条目及其资源标题（已清除的为空串），按 seq。
    fn snapshot_titles(&mut self, snapshot: SnapshotId) -> StoreResult<Vec<(AssetId, String)>>;

    // ---------- 运行与产物 ----------
    fn insert_run(&mut self, r: &RunRecord) -> StoreResult<()>;
    fn run(&mut self, id: RunId) -> StoreResult<Option<RunRecord>>;
    /// 构建的全部运行。
    fn runs_of_build(&mut self, build: BuildId) -> StoreResult<Vec<RunRecord>>;
    /// 按 ID 更新任务、状态、统计与结束时间。
    fn update_run(&mut self, r: &RunRecord) -> StoreResult<()>;
    fn cache_entry(&mut self, fingerprint: &str) -> StoreResult<Option<CacheEntry>>;
    /// 写入（同一指纹已存在时替换：强制重编译仍写入缓存）。
    fn put_cache_entry(&mut self, e: &CacheEntry) -> StoreResult<()>;
    fn output(&mut self, run: RunId, asset: &AssetId) -> StoreResult<Option<OutputRecord>>;
    /// 写入或替换产物（`seq` 必须是该运行快照中的条目）。
    fn put_output(&mut self, o: &OutputRecord) -> StoreResult<()>;
    /// 该目标的运行中该资源 `patch = stale` 的产物（丢弃修补时改为 none）。
    fn stale_outputs(
        &mut self,
        target: TargetId,
        asset: &AssetId,
    ) -> StoreResult<Vec<OutputRecord>>;
    /// 该目标对该资源最近一次的运行：所属构建 seq 最大、产生了非跳过产物的运行（每个构建中一个目标至多一次运行；
    /// 补编译到较早构建上的运行不会成为最近一次，§8.1 第 20 条），以及其中的指纹。
    fn latest_output(
        &mut self,
        target: TargetId,
        asset: &AssetId,
    ) -> StoreResult<Option<LatestOutput>>;
    /// 运行中 ok 与 patched 的产物（及最终文本、资源的媒体格式），按 seq，从 `after_seq` 之后取至多 `limit` 个。
    fn export_candidates(
        &mut self,
        run: RunId,
        after_seq: Option<u64>,
        limit: usize,
    ) -> StoreResult<Vec<ExportCandidate>>;

    // ---------- 修补 ----------
    fn patch(&mut self, target: TargetId, asset: &AssetId) -> StoreResult<Option<PatchRecord>>;
    /// 写入或替换（修补的文本 blob 由调用方先写入）。替换掉的文本 blob 不再被引用时回收。
    fn put_patch(&mut self, p: &PatchRecord) -> StoreResult<()>;
    /// 删除修补，回收它的文本 blob（仍被产物引用时保留）。返回是否存在。
    fn delete_patch(&mut self, target: TargetId, asset: &AssetId) -> StoreResult<bool>;
    /// 目标的全部修补。
    fn patches_of(&mut self, target: TargetId) -> StoreResult<Vec<PatchRecord>>;
    /// 删除该资源在全部目标上的修补（资源被清除时，§8.1 第 22 条），回收不再被引用的修补文本（已应用的仍被产物
    /// 引用）。返回删除的修补的主题。
    fn delete_patches_of_asset(&mut self, asset: &AssetId) -> StoreResult<PatchSubjects>;

    // ---------- 导出记录 ----------
    fn insert_export(&mut self, e: &ExportRecord) -> StoreResult<()>;
    fn export(&mut self, id: ExportId) -> StoreResult<Option<ExportRecord>>;
    /// queued / running 的导出记录的 ID 与路径（同一目录的并发导出的检查，§8.1 第 25 条）。
    fn active_exports(&mut self) -> StoreResult<Vec<(ExportId, String)>>;
    /// 任务中已完成、记了资源的项的资源（导出任务中为已导出的产物：metadata.jsonl 只列出它们）。
    fn done_item_assets(&mut self, job: JobId) -> StoreResult<BTreeSet<AssetId>>;
    /// 按 ID 更新任务、状态、计数与结束时间。
    fn update_export(&mut self, e: &ExportRecord) -> StoreResult<()>;

    // ---------- 编译读取的词表 ----------
    /// 全部资源库词条、蕴含、等价组的资源库成员、实体的固有属性；给出命名基准时另读它在各等价组中的成员名。
    fn compile_vocabulary(
        &mut self,
        target_vocabulary: Option<VocabularyId>,
    ) -> StoreResult<VocabularyRows>;
}

/// 导出的写入端（由 `descrit-export` 实现）：逐个文件写到服务器目录或 zip 流。`path` 为相对路径，以 `/` 分隔。
pub trait ExportSink: Send {
    /// 写一个文件：`len` 为字节数（zip 需要据此决定是否用 ZIP64），内容从 `body` 读出。
    fn put(&mut self, path: &str, len: u64, body: &mut dyn io::Read) -> io::Result<()>;
    /// 全部写完（zip 写出中央目录；服务器目录把这一批文件落盘、改为最终的名字并把目录落盘：之前它们只有临时名）。
    fn finish(self: Box<Self>) -> io::Result<()>;
}

/// 导出目录的现状（[`ExportSinks::inspect`]）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirState {
    Missing,
    Empty,
    NotEmpty,
    /// 已存在但不是目录
    NotDirectory,
}

/// 创建导出的写入端。
pub trait ExportSinks: Send + Sync {
    /// 解析导出路径：最深的已存在的上级目录解析符号链接，再接上其余部分（其余部分不能含 `.` 或 `..`）。返回
    /// 解析后的绝对路径与它的现状。
    fn inspect(&self, path: &Path) -> io::Result<(std::path::PathBuf, DirState)>;
    /// 创建目录（连同中间目录）。
    fn create_dir(&self, path: &Path) -> io::Result<()>;
    /// 删除空目录（新建导出失败时清理本次创建的目录）；不为空或不存在时什么也不做。
    fn remove_empty_dir(&self, path: &Path) -> io::Result<()>;
    /// 写到服务器目录 `root`：每个文件先写临时名（[`descrit_domain::temp_file_name`]，含 `tag`），`finish` 时落盘
    /// （fsync）后重命名，已存在的同名文件（续跑时上次写到一半或已写完的）被覆盖，再把涉及的目录落盘。
    fn dir(&self, root: &Path, tag: &str) -> io::Result<Box<dyn ExportSink>>;
    /// 目录中的全部文件（相对路径，`/` 分隔，递归，不跟随符号链接；符号链接本身也列出）。
    fn files(&self, root: &Path) -> io::Result<Vec<String>>;
    /// 删除目录中 `tag` 这次导出留下的临时文件（导出失败或取消时）。
    fn remove_temps(&self, root: &Path, tag: &str) -> io::Result<()>;
    /// 写成 zip 流（STORE；大于 4 GiB 时 ZIP64），不在服务器上落盘。
    fn zip(&self, out: Box<dyn Write + Send>) -> Box<dyn ExportSink>;
}
