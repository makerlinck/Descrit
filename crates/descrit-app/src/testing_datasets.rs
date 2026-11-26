//! `DatasetTx` 与 `ExportSinks` 的内存实现（只用于测试），与 SQLite 的约束一致：名称唯一、外键（引用的 profile、
//! 资源）、删除时一并删除下属的行。

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use descrit_domain::compile::{TermRow, VocabularyRows};
use descrit_domain::{
    AssetId, AssetStatus, BuildId, DatasetId, ExportId, OutputStatus, ProfileId, RunId, RunStatus,
    TargetId, TermTrait, Timestamp, VocabularyId,
};

use crate::testing::MemTx;
use crate::{
    BuildRecord, CacheEntry, DatasetRecord, DatasetTx, DirState, ExportCandidate, ExportRecord,
    ExportSink, ExportSinks, LatestOutput, MemberRef, OutputRecord, PatchRecord, PatchSubjects,
    ProfileRecord, ProfileVersionRecord, RunRecord, SnapshotEntry, SnapshotId, StoreError,
    StoreResult, TargetRecord,
};

/// M3 的内存表。
#[derive(Clone, Default)]
pub struct MemDatasets {
    pub profiles: BTreeMap<ProfileId, ProfileRecord>,
    pub versions: BTreeMap<(ProfileId, u32), ProfileVersionRecord>,
    pub datasets: BTreeMap<DatasetId, DatasetRecord>,
    pub members: BTreeSet<(DatasetId, AssetId)>,
    pub targets: BTreeMap<TargetId, TargetRecord>,
    /// 快照的数据集与条目（按 seq）
    pub snapshots: BTreeMap<SnapshotId, (DatasetId, Vec<SnapshotEntry>)>,
    pub next_snapshot: i64,
    pub builds: BTreeMap<BuildId, BuildRecord>,
    /// 按创建顺序
    pub runs: Vec<RunRecord>,
    pub cache: BTreeMap<String, CacheEntry>,
    pub outputs: BTreeMap<(RunId, u64), OutputRecord>,
    pub patches: BTreeMap<(TargetId, AssetId), PatchRecord>,
    pub exports: BTreeMap<ExportId, ExportRecord>,
}

fn err(m: impl Into<String>) -> StoreError {
    StoreError(m.into())
}

impl MemTx {
    fn d(&mut self) -> &mut MemDatasets {
        &mut self.s.m3
    }

    /// 删除一组运行的产物与导出记录（修补的 run 改为 None）。
    fn drop_runs(&mut self, runs: &BTreeSet<RunId>) {
        let m = self.d();
        m.outputs.retain(|(r, _), _| !runs.contains(r));
        m.exports.retain(|_, e| !runs.contains(&e.run));
        for p in m.patches.values_mut() {
            if p.run.is_some_and(|r| runs.contains(&r)) {
                p.run = None;
            }
        }
        m.runs.retain(|r| !runs.contains(&r.id));
    }

    fn drop_build(&mut self, id: BuildId) -> BTreeSet<TargetId> {
        let runs: BTreeSet<RunId> = self
            .s
            .m3
            .runs
            .iter()
            .filter(|r| r.build == id)
            .map(|r| r.id)
            .collect();
        let targets = self
            .s
            .m3
            .runs
            .iter()
            .filter(|r| r.build == id)
            .map(|r| r.target)
            .collect();
        self.drop_runs(&runs);
        if let Some(b) = self.d().builds.remove(&id) {
            self.d().snapshots.remove(&b.snapshot);
        }
        targets
    }

    fn drop_target(&mut self, id: TargetId) -> PatchSubjects {
        let runs: BTreeSet<RunId> = self
            .s
            .m3
            .runs
            .iter()
            .filter(|r| r.target == id)
            .map(|r| r.id)
            .collect();
        self.drop_runs(&runs);
        let m = self.d();
        let subjects: PatchSubjects = m
            .patches
            .keys()
            .filter(|(t, _)| *t == id)
            .cloned()
            .collect();
        m.patches.retain(|(t, _), _| *t != id);
        m.exports.retain(|_, e| e.target != id);
        m.targets.remove(&id);
        subjects
    }

    /// 回收不再被引用的 blob（与 SQLite 的 delete_unreferenced_blob 同一定义）。
    pub(crate) fn blob_referenced(&self, hash: &str) -> bool {
        let m = &self.s.m3;
        self.s.baselines.values().any(|b| b.content_hash == hash)
            || self.s.revisions.values().any(|r| r.content_hash == hash)
            || m.snapshots
                .values()
                .any(|(_, es)| es.iter().any(|e| e.content_hash == hash))
            || m.patches.values().any(|p| p.content_hash == hash)
            || m.outputs
                .values()
                .any(|o| o.patch_hash.as_deref() == Some(hash))
    }

    fn gc(&mut self) {
        let hashes: Vec<String> = self.s.blobs.keys().cloned().collect();
        for h in hashes {
            if !self.blob_referenced(&h) {
                self.s.blobs.remove(&h);
            }
        }
    }

    fn patch_subjects(&self, targets: &BTreeSet<TargetId>) -> PatchSubjects {
        self.s
            .m3
            .patches
            .keys()
            .filter(|(t, _)| targets.contains(t))
            .cloned()
            .collect()
    }

    /// 资源被清除时：数据集成员删除，快照条目标为 purged（与 SQLite 的触发器一致）。
    pub(crate) fn purge_dataset_rows(&mut self, id: &AssetId) {
        let m = self.d();
        m.members.retain(|(_, a)| a != id);
        for (_, entries) in m.snapshots.values_mut() {
            for e in entries.iter_mut() {
                if &e.asset_id == id {
                    e.purged = true;
                }
            }
        }
    }

    fn run_by_id(&self, id: RunId) -> Option<&RunRecord> {
        self.s.m3.runs.iter().find(|r| r.id == id)
    }
}

impl DatasetTx for MemTx {
    fn profile(&mut self, id: ProfileId) -> StoreResult<Option<ProfileRecord>> {
        Ok(self.s.m3.profiles.get(&id).cloned())
    }

    fn profile_named(&mut self, name: &str) -> StoreResult<Option<ProfileRecord>> {
        Ok(self
            .s
            .m3
            .profiles
            .values()
            .find(|p| p.name == name)
            .cloned())
    }

    fn insert_profile(&mut self, p: &ProfileRecord) -> StoreResult<()> {
        if self.s.m3.profiles.values().any(|o| o.name == p.name) {
            return Err(err("UNIQUE constraint failed: profiles.name"));
        }
        self.d().profiles.insert(p.id, p.clone());
        Ok(())
    }

    fn update_profile(&mut self, p: &ProfileRecord) -> StoreResult<()> {
        if self
            .s
            .m3
            .profiles
            .values()
            .any(|o| o.name == p.name && o.id != p.id)
        {
            return Err(err("UNIQUE constraint failed: profiles.name"));
        }
        self.d().profiles.insert(p.id, p.clone());
        Ok(())
    }

    fn delete_profile(&mut self, id: ProfileId) -> StoreResult<()> {
        if self.s.m3.targets.values().any(|t| t.profile == id)
            || self.s.m3.runs.iter().any(|r| r.profile == id)
        {
            return Err(err("FOREIGN KEY constraint failed"));
        }
        let m = self.d();
        m.profiles.remove(&id);
        m.versions.retain(|(p, _), _| *p != id);
        Ok(())
    }

    fn profile_version(
        &mut self,
        id: ProfileId,
        version: u32,
    ) -> StoreResult<Option<ProfileVersionRecord>> {
        Ok(self.s.m3.versions.get(&(id, version)).cloned())
    }

    fn insert_profile_version(&mut self, v: &ProfileVersionRecord) -> StoreResult<()> {
        if !self.s.m3.profiles.contains_key(&v.profile) {
            return Err(err("FOREIGN KEY constraint failed"));
        }
        self.d().versions.insert((v.profile, v.version), v.clone());
        Ok(())
    }

    fn profile_users(&mut self, id: ProfileId) -> StoreResult<(Option<TargetId>, Option<RunId>)> {
        let m = &self.s.m3;
        Ok((
            m.targets.values().find(|t| t.profile == id).map(|t| t.id),
            m.runs.iter().find(|r| r.profile == id).map(|r| r.id),
        ))
    }

    fn profile_datasets(&mut self, id: ProfileId) -> StoreResult<Vec<DatasetId>> {
        let set: BTreeSet<DatasetId> = self
            .s
            .m3
            .targets
            .values()
            .filter(|t| t.profile == id)
            .map(|t| t.dataset)
            .collect();
        Ok(set.into_iter().collect())
    }

    fn dataset(&mut self, id: DatasetId) -> StoreResult<Option<DatasetRecord>> {
        Ok(self.s.m3.datasets.get(&id).cloned())
    }

    fn dataset_named(&mut self, name: &str) -> StoreResult<Option<DatasetRecord>> {
        Ok(self
            .s
            .m3
            .datasets
            .values()
            .find(|d| d.name == name)
            .cloned())
    }

    fn insert_dataset(&mut self, d: &DatasetRecord) -> StoreResult<()> {
        if self.s.m3.datasets.values().any(|o| o.name == d.name) {
            return Err(err("UNIQUE constraint failed: datasets.name"));
        }
        self.d().datasets.insert(d.id, d.clone());
        Ok(())
    }

    fn update_dataset(&mut self, d: &DatasetRecord) -> StoreResult<()> {
        if self
            .s
            .m3
            .datasets
            .values()
            .any(|o| o.name == d.name && o.id != d.id)
        {
            return Err(err("UNIQUE constraint failed: datasets.name"));
        }
        self.d().datasets.insert(d.id, d.clone());
        Ok(())
    }

    fn delete_dataset(&mut self, id: DatasetId) -> StoreResult<PatchSubjects> {
        let builds: Vec<BuildId> = self
            .s
            .m3
            .builds
            .values()
            .filter(|b| b.dataset == id)
            .map(|b| b.id)
            .collect();
        for b in builds {
            self.drop_build(b);
        }
        let targets: Vec<TargetId> = self
            .s
            .m3
            .targets
            .values()
            .filter(|t| t.dataset == id)
            .map(|t| t.id)
            .collect();
        let mut subjects = Vec::new();
        for t in targets {
            subjects.extend(self.drop_target(t));
        }
        let m = self.d();
        m.members.retain(|(d, _)| *d != id);
        m.exports.retain(|_, e| e.dataset != id);
        m.datasets.remove(&id);
        self.gc();
        Ok(subjects)
    }

    fn dataset_member_count(&mut self, id: DatasetId) -> StoreResult<u64> {
        Ok(self.s.m3.members.iter().filter(|(d, _)| *d == id).count() as u64)
    }

    fn add_dataset_members(
        &mut self,
        id: DatasetId,
        assets: &[AssetId],
        _at: Timestamp,
    ) -> StoreResult<u64> {
        if !self.s.m3.datasets.contains_key(&id) {
            return Err(err("dataset not found"));
        }
        let mut added = 0;
        for a in assets {
            if self.s.assets.contains_key(a) && self.s.m3.members.insert((id, a.clone())) {
                added += 1;
            }
        }
        Ok(added)
    }

    fn remove_dataset_members(&mut self, id: DatasetId, assets: &[AssetId]) -> StoreResult<u64> {
        let mut removed = 0;
        for a in assets {
            if self.s.m3.members.remove(&(id, a.clone())) {
                removed += 1;
            }
        }
        Ok(removed)
    }

    fn dataset_active_members(&mut self, id: DatasetId) -> StoreResult<Vec<AssetId>> {
        Ok(self
            .s
            .m3
            .members
            .iter()
            .filter(|(d, a)| {
                *d == id
                    && self
                        .s
                        .assets
                        .get(a)
                        .is_some_and(|(_, st)| *st == AssetStatus::Active)
            })
            .map(|(_, a)| a.clone())
            .collect())
    }

    fn datasets_of(&mut self, assets: &[AssetId]) -> StoreResult<Vec<DatasetId>> {
        let set: BTreeSet<&AssetId> = assets.iter().collect();
        let out: BTreeSet<DatasetId> = self
            .s
            .m3
            .members
            .iter()
            .filter(|(_, a)| set.contains(a))
            .map(|(d, _)| *d)
            .collect();
        Ok(out.into_iter().collect())
    }

    fn snapshot_datasets(&mut self, asset: &AssetId) -> StoreResult<Vec<DatasetId>> {
        let out: BTreeSet<DatasetId> = self
            .s
            .m3
            .snapshots
            .values()
            .filter(|(_, es)| es.iter().any(|e| &e.asset_id == asset))
            .map(|(d, _)| *d)
            .collect();
        Ok(out.into_iter().collect())
    }

    fn active_asset_ids(&mut self) -> StoreResult<Vec<AssetId>> {
        Ok(self
            .s
            .assets
            .iter()
            .filter(|(_, (_, st))| *st == AssetStatus::Active)
            .map(|(a, _)| a.clone())
            .collect())
    }

    fn dataset_busy(
        &mut self,
        id: DatasetId,
        target: Option<TargetId>,
        build: Option<BuildId>,
    ) -> StoreResult<bool> {
        let m = &self.s.m3;
        let in_scope = |r: &RunRecord| {
            m.builds.get(&r.build).is_some_and(|b| b.dataset == id)
                && target.is_none_or(|t| r.target == t)
                && build.is_none_or(|b| r.build == b)
        };
        let runs = m.runs.iter().any(|r| in_scope(r) && r.status.is_active());
        let exports = m.exports.values().any(|e| {
            e.status.is_active() && m.runs.iter().find(|r| r.id == e.run).is_some_and(in_scope)
        });
        Ok(runs || exports)
    }

    fn target(&mut self, id: TargetId) -> StoreResult<Option<TargetRecord>> {
        Ok(self.s.m3.targets.get(&id).cloned())
    }

    fn targets_of(&mut self, dataset: DatasetId) -> StoreResult<Vec<TargetRecord>> {
        let mut out: Vec<TargetRecord> = self
            .s
            .m3
            .targets
            .values()
            .filter(|t| t.dataset == dataset)
            .cloned()
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name).then(a.id.cmp(&b.id)));
        Ok(out)
    }

    fn target_named(
        &mut self,
        dataset: DatasetId,
        name: &str,
    ) -> StoreResult<Option<TargetRecord>> {
        Ok(self
            .s
            .m3
            .targets
            .values()
            .find(|t| t.dataset == dataset && t.name == name)
            .cloned())
    }

    fn insert_target(&mut self, t: &TargetRecord) -> StoreResult<()> {
        if !self.s.m3.profiles.contains_key(&t.profile)
            || !self.s.m3.datasets.contains_key(&t.dataset)
        {
            return Err(err("FOREIGN KEY constraint failed"));
        }
        if self
            .s
            .m3
            .targets
            .values()
            .any(|o| o.dataset == t.dataset && o.name == t.name)
        {
            return Err(err(
                "UNIQUE constraint failed: dataset_targets.dataset_id, dataset_targets.name",
            ));
        }
        self.d().targets.insert(t.id, t.clone());
        Ok(())
    }

    fn update_target(&mut self, t: &TargetRecord) -> StoreResult<()> {
        if self
            .s
            .m3
            .targets
            .values()
            .any(|o| o.dataset == t.dataset && o.name == t.name && o.id != t.id)
        {
            return Err(err(
                "UNIQUE constraint failed: dataset_targets.dataset_id, dataset_targets.name",
            ));
        }
        self.d().targets.insert(t.id, t.clone());
        Ok(())
    }

    fn delete_target(&mut self, id: TargetId) -> StoreResult<PatchSubjects> {
        let subjects = self.drop_target(id);
        self.gc();
        Ok(subjects)
    }

    fn freeze_snapshot(
        &mut self,
        dataset: DatasetId,
        _at: Timestamp,
    ) -> StoreResult<(SnapshotId, u64)> {
        let members = self.dataset_active_members(dataset)?;
        let mut entries = Vec::with_capacity(members.len());
        for (seq, a) in members.into_iter().enumerate() {
            let b = self
                .s
                .baselines
                .get(&a)
                .ok_or_else(|| err(format!("{a} has no baseline")))?;
            entries.push(SnapshotEntry {
                seq: seq as u64,
                asset_id: a,
                revision: b.revision,
                content_hash: b.content_hash.clone(),
                review_state: b.review_state,
                purged: false,
            });
        }
        let m = self.d();
        m.next_snapshot += 1;
        let id = SnapshotId(m.next_snapshot);
        let n = entries.len() as u64;
        m.snapshots.insert(id, (dataset, entries));
        Ok((id, n))
    }

    fn insert_build(&mut self, b: &BuildRecord) -> StoreResult<()> {
        if self
            .s
            .m3
            .builds
            .values()
            .any(|o| o.dataset == b.dataset && o.seq == b.seq)
        {
            return Err(err(
                "UNIQUE constraint failed: builds.dataset_id, builds.seq",
            ));
        }
        self.d().builds.insert(b.id, b.clone());
        Ok(())
    }

    fn build(&mut self, id: BuildId) -> StoreResult<Option<BuildRecord>> {
        Ok(self.s.m3.builds.get(&id).cloned())
    }

    fn update_build(&mut self, b: &BuildRecord) -> StoreResult<()> {
        self.d().builds.insert(b.id, b.clone());
        Ok(())
    }

    fn delete_build(&mut self, id: BuildId) -> StoreResult<PatchSubjects> {
        let targets = self.drop_build(id);
        self.gc();
        Ok(self.patch_subjects(&targets))
    }

    fn snapshot_entry(
        &mut self,
        snapshot: SnapshotId,
        asset: &AssetId,
    ) -> StoreResult<Option<SnapshotEntry>> {
        Ok(self
            .s
            .m3
            .snapshots
            .get(&snapshot)
            .and_then(|(_, es)| es.iter().find(|e| &e.asset_id == asset).cloned()))
    }

    fn snapshot_entry_at(
        &mut self,
        snapshot: SnapshotId,
        seq: u64,
    ) -> StoreResult<Option<SnapshotEntry>> {
        Ok(self
            .s
            .m3
            .snapshots
            .get(&snapshot)
            .and_then(|(_, es)| es.iter().find(|e| e.seq == seq).cloned()))
    }

    fn snapshot_titles(&mut self, snapshot: SnapshotId) -> StoreResult<Vec<(AssetId, String)>> {
        let Some((_, entries)) = self.s.m3.snapshots.get(&snapshot) else {
            return Ok(Vec::new());
        };
        Ok(entries
            .iter()
            .map(|e| {
                let title = if e.purged {
                    String::new()
                } else {
                    self.s
                        .assets
                        .get(&e.asset_id)
                        .map(|(a, _)| a.title.clone())
                        .unwrap_or_default()
                };
                (e.asset_id.clone(), title)
            })
            .collect())
    }

    fn insert_run(&mut self, r: &RunRecord) -> StoreResult<()> {
        let m = &self.s.m3;
        if m.runs
            .iter()
            .any(|o| o.build == r.build && o.target == r.target)
        {
            return Err(err(
                "UNIQUE constraint failed: compile_runs.build_id, compile_runs.target_id",
            ));
        }
        if !m.builds.contains_key(&r.build)
            || !m.targets.contains_key(&r.target)
            || !m.profiles.contains_key(&r.profile)
        {
            return Err(err("FOREIGN KEY constraint failed"));
        }
        self.d().runs.push(r.clone());
        Ok(())
    }

    fn run(&mut self, id: RunId) -> StoreResult<Option<RunRecord>> {
        Ok(self.run_by_id(id).cloned())
    }

    fn runs_of_build(&mut self, build: BuildId) -> StoreResult<Vec<RunRecord>> {
        Ok(self
            .s
            .m3
            .runs
            .iter()
            .filter(|r| r.build == build)
            .cloned()
            .collect())
    }

    fn update_run(&mut self, r: &RunRecord) -> StoreResult<()> {
        let run = self
            .d()
            .runs
            .iter_mut()
            .find(|o| o.id == r.id)
            .ok_or_else(|| err(format!("run {} not found", r.id)))?;
        run.job = r.job;
        run.status = r.status;
        run.stats = r.stats;
        run.finished_at = r.finished_at;
        Ok(())
    }

    fn cache_entry(&mut self, fingerprint: &str) -> StoreResult<Option<CacheEntry>> {
        Ok(self.s.m3.cache.get(fingerprint).cloned())
    }

    fn put_cache_entry(&mut self, e: &CacheEntry) -> StoreResult<()> {
        self.d().cache.insert(e.fingerprint.clone(), e.clone());
        Ok(())
    }

    fn output(&mut self, run: RunId, asset: &AssetId) -> StoreResult<Option<OutputRecord>> {
        let Some(r) = self.run_by_id(run) else {
            return Ok(None);
        };
        let snapshot = r.snapshot;
        let Some(e) = self.snapshot_entry(snapshot, asset)? else {
            return Ok(None);
        };
        Ok(self.s.m3.outputs.get(&(run, e.seq)).cloned())
    }

    fn put_output(&mut self, o: &OutputRecord) -> StoreResult<()> {
        if !self.s.m3.cache.contains_key(&o.fingerprint) {
            return Err(err(
                "FOREIGN KEY constraint failed: outputs.input_fingerprint",
            ));
        }
        let consistent = (o.status == OutputStatus::Patched)
            == (o.patch == descrit_domain::PatchState::Applied)
            && (o.status == OutputStatus::Patched) == o.patch_hash.is_some()
            && (o.status == OutputStatus::Skipped) == o.skip_reason.is_some();
        if !consistent {
            return Err(err("CHECK constraint failed: outputs"));
        }
        self.d().outputs.insert((o.run, o.seq), o.clone());
        Ok(())
    }

    fn stale_outputs(
        &mut self,
        target: TargetId,
        asset: &AssetId,
    ) -> StoreResult<Vec<OutputRecord>> {
        let runs: Vec<(RunId, SnapshotId)> = self
            .s
            .m3
            .runs
            .iter()
            .filter(|r| r.target == target)
            .map(|r| (r.id, r.snapshot))
            .collect();
        let mut out = Vec::new();
        for (run, snapshot) in runs {
            if let Some(e) = self.snapshot_entry(snapshot, asset)?
                && let Some(o) = self.s.m3.outputs.get(&(run, e.seq))
                && o.patch == descrit_domain::PatchState::Stale
            {
                out.push(o.clone());
            }
        }
        Ok(out)
    }

    fn latest_output(
        &mut self,
        target: TargetId,
        asset: &AssetId,
    ) -> StoreResult<Option<LatestOutput>> {
        // 按所属构建的 seq 从大到小
        let mut runs: Vec<(u64, RunId, SnapshotId)> = self
            .s
            .m3
            .runs
            .iter()
            .filter(|r| r.target == target)
            .map(|r| {
                (
                    self.s.m3.builds.get(&r.build).map_or(0, |b| b.seq),
                    r.id,
                    r.snapshot,
                )
            })
            .collect();
        runs.sort_by_key(|r| std::cmp::Reverse(r.0));
        for (build_seq, run, snapshot) in runs {
            if let Some(e) = self.snapshot_entry(snapshot, asset)?
                && let Some(o) = self.s.m3.outputs.get(&(run, e.seq))
                && o.status != OutputStatus::Skipped
            {
                return Ok(Some(LatestOutput {
                    run,
                    build_seq,
                    fingerprint: o.fingerprint.clone(),
                }));
            }
        }
        Ok(None)
    }

    fn export_candidates(
        &mut self,
        run: RunId,
        after_seq: Option<u64>,
        limit: usize,
    ) -> StoreResult<Vec<ExportCandidate>> {
        let Some(r) = self.run_by_id(run) else {
            return Ok(Vec::new());
        };
        let Some((_, entries)) = self.s.m3.snapshots.get(&r.snapshot) else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for e in entries
            .iter()
            .filter(|e| after_seq.is_none_or(|a| e.seq > a))
        {
            let Some(o) = self.s.m3.outputs.get(&(run, e.seq)) else {
                continue;
            };
            if o.status == OutputStatus::Skipped {
                continue;
            }
            let text = match &o.patch_hash {
                Some(h) => self.s.blobs.get(h).cloned().unwrap_or_default(),
                None => self
                    .s
                    .m3
                    .cache
                    .get(&o.fingerprint)
                    .and_then(|c| c.text.clone())
                    .unwrap_or_default(),
            };
            let asset = (!e.purged)
                .then(|| self.s.assets.get(&e.asset_id))
                .flatten();
            out.push(ExportCandidate {
                seq: e.seq,
                asset_id: e.asset_id.clone(),
                purged: e.purged,
                media: asset.map(|(a, _)| a.media),
                title: asset.map(|(a, _)| a.title.clone()).unwrap_or_default(),
                text,
            });
            if out.len() == limit {
                break;
            }
        }
        Ok(out)
    }

    fn patch(&mut self, target: TargetId, asset: &AssetId) -> StoreResult<Option<PatchRecord>> {
        Ok(self.s.m3.patches.get(&(target, asset.clone())).cloned())
    }

    fn put_patch(&mut self, p: &PatchRecord) -> StoreResult<()> {
        if !self.s.blobs.contains_key(&p.content_hash) || !self.s.m3.targets.contains_key(&p.target)
        {
            return Err(err("FOREIGN KEY constraint failed: patches"));
        }
        let old = self
            .d()
            .patches
            .insert((p.target, p.asset.clone()), p.clone());
        if let Some(old) = old
            && old.content_hash != p.content_hash
            && !self.blob_referenced(&old.content_hash)
        {
            self.s.blobs.remove(&old.content_hash);
        }
        Ok(())
    }

    fn delete_patch(&mut self, target: TargetId, asset: &AssetId) -> StoreResult<bool> {
        let Some(old) = self.d().patches.remove(&(target, asset.clone())) else {
            return Ok(false);
        };
        if !self.blob_referenced(&old.content_hash) {
            self.s.blobs.remove(&old.content_hash);
        }
        Ok(true)
    }

    fn delete_patches_of_asset(&mut self, asset: &AssetId) -> StoreResult<PatchSubjects> {
        let targets: Vec<TargetId> = self
            .s
            .m3
            .patches
            .keys()
            .filter(|(_, a)| a == asset)
            .map(|(t, _)| *t)
            .collect();
        for t in &targets {
            self.delete_patch(*t, asset)?;
        }
        Ok(targets.into_iter().map(|t| (t, asset.clone())).collect())
    }

    fn patches_of(&mut self, target: TargetId) -> StoreResult<Vec<PatchRecord>> {
        Ok(self
            .s
            .m3
            .patches
            .values()
            .filter(|p| p.target == target)
            .cloned()
            .collect())
    }

    fn insert_export(&mut self, e: &ExportRecord) -> StoreResult<()> {
        self.d().exports.insert(e.id, e.clone());
        Ok(())
    }

    fn export(&mut self, id: ExportId) -> StoreResult<Option<ExportRecord>> {
        Ok(self.s.m3.exports.get(&id).cloned())
    }

    fn active_exports(&mut self) -> StoreResult<Vec<(ExportId, String)>> {
        Ok(self
            .s
            .m3
            .exports
            .values()
            .filter(|e| e.status.is_active())
            .map(|e| (e.id, e.path.clone()))
            .collect())
    }

    fn done_item_assets(&mut self, job: descrit_domain::JobId) -> StoreResult<BTreeSet<AssetId>> {
        Ok(self
            .s
            .items
            .get(&job)
            .map(|items| {
                items
                    .iter()
                    .filter(|i| i.status == descrit_domain::ItemStatus::Done)
                    .filter_map(|i| i.asset_id.clone())
                    .collect()
            })
            .unwrap_or_default())
    }

    fn update_export(&mut self, e: &ExportRecord) -> StoreResult<()> {
        let x = self
            .d()
            .exports
            .get_mut(&e.id)
            .ok_or_else(|| err("export not found"))?;
        x.job = e.job;
        x.status = e.status;
        x.exported = e.exported;
        x.skipped = e.skipped;
        x.finished_at = e.finished_at;
        Ok(())
    }

    fn compile_vocabulary(
        &mut self,
        target_vocabulary: Option<VocabularyId>,
    ) -> StoreResult<VocabularyRows> {
        let s = &self.s;
        let terms = s
            .terms
            .values()
            .map(|t| TermRow {
                id: t.id,
                name: t.name.clone(),
                category: t.category,
                verbatim: t.traits.contains(&TermTrait::Verbatim),
                deprecated: t.deprecated,
                replaced_by: t.replaced_by,
                entity: t.entity,
            })
            .collect();
        let groups = s
            .equivalence_members
            .iter()
            .filter_map(|(m, g)| match m {
                MemberRef::Library(t) => Some((*g, *t)),
                MemberRef::Reference(_) => None,
            })
            .collect();
        let vocabulary_names = match target_vocabulary {
            None => Vec::new(),
            Some(v) => s
                .equivalence_members
                .iter()
                .filter_map(|(m, g)| match m {
                    MemberRef::Reference(r) => s
                        .reference_terms
                        .get(r)
                        .filter(|rt| rt.vocabulary == v)
                        .map(|rt| (*g, rt.name.clone())),
                    MemberRef::Library(_) => None,
                })
                .collect(),
        };
        Ok(VocabularyRows {
            terms,
            implications: s.implications.iter().copied().collect(),
            groups,
            vocabulary_names,
            intrinsics: s.intrinsics.iter().copied().collect(),
        })
    }
}

/// 导出的内存写入端：目录导出写进共享的文件表；zip 写出「路径\t字节数\n内容」的序列（测试只核对写了什么）。
#[derive(Clone, Default)]
pub struct MemExports(pub Arc<Mutex<BTreeMap<PathBuf, Vec<u8>>>>);

struct MemDirSink {
    root: PathBuf,
    files: Arc<Mutex<BTreeMap<PathBuf, Vec<u8>>>>,
}

impl ExportSink for MemDirSink {
    fn put(&mut self, path: &str, len: u64, body: &mut dyn Read) -> io::Result<()> {
        let mut bytes = Vec::new();
        body.read_to_end(&mut bytes)?;
        assert_eq!(bytes.len() as u64, len, "{path}");
        self.files
            .lock()
            .unwrap()
            .insert(self.root.join(path), bytes);
        Ok(())
    }

    fn finish(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
}

struct MemZipSink(Box<dyn Write + Send>);

impl ExportSink for MemZipSink {
    fn put(&mut self, path: &str, len: u64, body: &mut dyn Read) -> io::Result<()> {
        writeln!(self.0, "{path}\t{len}")?;
        io::copy(body, &mut self.0)?;
        writeln!(self.0)?;
        Ok(())
    }

    fn finish(self: Box<Self>) -> io::Result<()> {
        Ok(())
    }
}

impl ExportSinks for MemExports {
    fn inspect(&self, path: &Path) -> io::Result<(PathBuf, DirState)> {
        let files = self.0.lock().unwrap();
        let state = if files.contains_key(path) {
            DirState::NotDirectory
        } else if files.keys().any(|p| p.starts_with(path)) {
            DirState::NotEmpty
        } else if files.contains_key(&path.join(".dir")) {
            DirState::Empty
        } else {
            DirState::Missing
        };
        Ok((path.to_path_buf(), state))
    }

    fn create_dir(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }

    fn remove_empty_dir(&self, _path: &Path) -> io::Result<()> {
        Ok(())
    }

    fn dir(&self, root: &Path, _tag: &str) -> io::Result<Box<dyn ExportSink>> {
        Ok(Box::new(MemDirSink {
            root: root.to_path_buf(),
            files: self.0.clone(),
        }))
    }

    fn files(&self, root: &Path) -> io::Result<Vec<String>> {
        Ok(self
            .0
            .lock()
            .unwrap()
            .keys()
            .filter_map(|p| p.strip_prefix(root).ok())
            .map(|p| p.to_string_lossy().replace('\\', "/"))
            .filter(|p| p != ".dir")
            .collect())
    }

    fn remove_temps(&self, root: &Path, tag: &str) -> io::Result<()> {
        self.0.lock().unwrap().retain(|p, _| {
            !(p.starts_with(root) && descrit_domain::is_temp_file_of(&p.to_string_lossy(), tag))
        });
        Ok(())
    }

    fn zip(&self, out: Box<dyn Write + Send>) -> Box<dyn ExportSink> {
        Box::new(MemZipSink(out))
    }
}

/// 运行状态是否已结束（测试辅助）。
pub fn run_finished(status: RunStatus) -> bool {
    !status.is_active()
}
