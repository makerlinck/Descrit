//! 端口的内存实现，只用于本 crate 的测试。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use descrit_domain::{
    Asset, AssetId, AssetOrigin, AssetStatus, BatchId, BatchStatus, BatchVerdict, Collection,
    CollectionId, CollectionKind, Deprecation, EntityId, EntityKind, EquivalenceGroupId,
    ExecutionProvider, Issue, IssueId, IssueKind, IssueStatus, IssueSubject, ItemResult,
    ItemStatus, Job, JobError, JobId, JobItem, JobStatus, MediaType, ModelProblem, Promotion,
    Proposal, ProposalId, ProposalKind, ProposalStatus, RatingScores, ReferenceSize,
    ReferenceTermId, ResourceClass, ReviewState, Source, TermCategory, TermId, TermTrait,
    Timestamp, UploadSession, UploadSessionId, UploadState, VocabularyId, item_error_retryable,
    near_key,
};

use crate::{
    App, BaselineRecord, BaselineState, BaselineWrite, BatchCounters, BatchMemberRecord, Cas,
    CatalogEntry, CatalogFile, CatalogKind, CatalogState, Clock, EntityRecord, EntryCandidate,
    Event, EventSink, FetchDone, FetchError, FetchObserver, FetchRequest, IdGen, ImageDecoder,
    ImageInfo, ImportRoot, ItemState, JobWaker, LoadedSession, LocalFiles, ManifestSource,
    MediaError, MemberRef, MemberSet, ModelError, ModelInfo, ModelRegistry, Models, OpenedFile,
    Ports, PreparedInput, ReferenceTermInput, ReferenceTermRecord, ReferenceVocabularyRecord,
    ReviewBatchRecord, RevisionRecord, RgbaImage, RuntimeOrigin, RuntimeStatus, StagedBlob, Step,
    Store, StoreError, StoreResult, TableTag, TagCategory, TagTable, TaggerOutput, TaggerSession,
    TermRecord, Thresholds, Thumbnailer, Tx, UploadStaging,
};

#[derive(Clone, Debug)]
pub struct MemItem {
    pub item: JobItem,
    pub status: ItemStatus,
    pub error: Option<JobError>,
    pub asset_id: Option<AssetId>,
}

/// 资源的当前基准行与投影（词条 ID，按基准顺序）。
#[derive(Clone, Debug, PartialEq)]
pub struct MemBaseline {
    pub revision: u64,
    pub review_state: ReviewState,
    pub protected: bool,
    pub content_hash: String,
    pub updated_at: Option<Timestamp>,
    pub term_ids: Vec<TermId>,
    pub item_terms: Vec<Vec<TermId>>,
    /// open 的 pending_proposals 问题数（与 SQLite 的触发器一样增量维护，提交时与问题核对）
    pub open_issues: u64,
    /// 使它升为 sampled 的批次
    pub review_batch: Option<BatchId>,
}

#[derive(Clone, Default)]
pub struct MemState {
    // 数据库（事务内修改，提交时写回）
    pub assets: BTreeMap<AssetId, (Asset, AssetStatus)>,
    pub sources: Vec<Source>,
    pub collections: BTreeMap<CollectionId, Collection>,
    pub members: BTreeSet<(CollectionId, AssetId)>,
    pub jobs: BTreeMap<JobId, Job>,
    pub items: BTreeMap<JobId, Vec<MemItem>>,
    pub uploads: BTreeMap<UploadSessionId, UploadSession>,
    pub terms: BTreeMap<TermId, TermRecord>,
    pub aliases: BTreeMap<String, TermId>,
    pub implications: BTreeSet<(TermId, TermId)>,
    pub baselines: BTreeMap<AssetId, MemBaseline>,
    pub blobs: BTreeMap<String, String>,
    pub revisions: BTreeMap<(AssetId, u64), RevisionRecord>,
    pub proposals: BTreeMap<ProposalId, Proposal>,
    pub settings: BTreeMap<String, String>,
    pub llm_providers: BTreeMap<String, crate::LlmProviderRecord>,
    pub region_providers: BTreeMap<String, crate::RegionProviderRecord>,
    pub prompt_presets:
        BTreeMap<descrit_domain::UserPresetId, descrit_domain::prompt::PromptPreset>,
    pub prompt_versions:
        BTreeMap<(descrit_domain::UserPresetId, u32), descrit_domain::prompt::PromptVersion>,
    /// 调用记录：(资源, 步骤) → 最近一次
    pub annotation_calls: BTreeMap<(AssetId, descrit_domain::CallStep), descrit_domain::CallRecord>,
    pub vocabularies: BTreeMap<VocabularyId, ReferenceVocabularyRecord>,
    pub reference_terms: BTreeMap<ReferenceTermId, ReferenceTermRecord>,
    /// 上一个分配的 reference_term_id（与 SQLite 的 AUTOINCREMENT 一样不复用）
    pub last_reference_term: i64,
    pub equivalence_groups: BTreeMap<EquivalenceGroupId, Timestamp>,
    pub equivalence_members: BTreeMap<MemberRef, EquivalenceGroupId>,
    pub entities: BTreeMap<EntityId, EntityRecord>,
    pub intrinsics: BTreeSet<(EntityId, TermId)>,
    pub issues: BTreeMap<IssueId, Issue>,
    /// (类型, 状态) → 问题数（与 SQLite 的 issue_counts 一样增量维护，提交时与问题核对）
    pub issue_counts: BTreeMap<(IssueKind, IssueStatus), i64>,
    /// 抽检批次（`counts` 不存储：读取时按与 SQLite 触发器相同的定义计算）
    pub batches: BTreeMap<BatchId, ReviewBatchRecord>,
    pub batch_members: BTreeMap<(BatchId, AssetId), BatchMemberRecord>,
    /// 注入的存储错误：写入名称为它的参考词库时失败（测试模型标签表的登记互不影响）
    pub fail_vocabulary: Option<String>,
    /// M3：数据集、构建与产物
    pub m3: crate::testing_datasets::MemDatasets,
    // 文件（直接修改）
    pub cas: BTreeMap<AssetId, Vec<u8>>,
    pub cas_tmp: BTreeMap<PathBuf, Vec<u8>>,
    pub thumbs: BTreeSet<(AssetId, u32)>,
    pub staged: BTreeMap<(UploadSessionId, String), Vec<u8>>,
    pub files: BTreeMap<PathBuf, Vec<u8>>,
    /// 符号链接：路径前缀 → 目标
    pub links: BTreeMap<PathBuf, PathBuf>,
}

type Shared = Arc<Mutex<MemState>>;

struct MemStore(Shared);

pub(crate) struct MemTx {
    shared: Shared,
    pub(crate) s: MemState,
}

impl Store for MemStore {
    fn begin(&self) -> StoreResult<Box<dyn Tx + '_>> {
        let s = self.0.lock().unwrap().clone();
        Ok(Box::new(MemTx {
            shared: self.0.clone(),
            s,
        }))
    }

    /// 正文为记录的 JSON（与 SQLite 一样经 JSON 往返，记录的字段都要能读回）。
    fn encode_call(&self, record: &descrit_domain::CallRecord) -> StoreResult<crate::EncodedCall> {
        Ok(crate::EncodedCall {
            summary: record.summary(),
            body: serde_json::to_vec(record).map_err(|e| StoreError(e.to_string()))?,
        })
    }
}

impl MemTx {
    /// 参考词库的名称唯一、每个模型至多一个（与 SQLite 的 UNIQUE 一致）。
    fn check_vocabulary_unique(&self, v: &ReferenceVocabularyRecord) -> StoreResult<()> {
        for other in self.s.vocabularies.values().filter(|o| o.id != v.id) {
            if other.name == v.name {
                return Err(StoreError(format!(
                    "UNIQUE reference_vocabularies.name {}",
                    v.name
                )));
            }
            if v.origin.model_id().is_some() && other.origin.model_id() == v.origin.model_id() {
                return Err(StoreError(format!(
                    "UNIQUE reference_vocabularies.model_id {:?}",
                    v.origin.model_id()
                )));
            }
        }
        Ok(())
    }
}

impl MemTx {
    /// 同一 kind 中名称唯一（与 SQLite 的 UNIQUE (kind, name) 一致）。
    fn check_entity_name(&self, entity: &EntityRecord) -> StoreResult<()> {
        if self
            .s
            .entities
            .values()
            .any(|e| e.id != entity.id && e.kind == entity.kind && e.name == entity.name)
        {
            return Err(StoreError(format!(
                "UNIQUE entities (kind, name) {} {}",
                entity.kind.as_str(),
                entity.name
            )));
        }
        Ok(())
    }

    /// 与 SQLite 的 CHECK 与部分唯一索引 issues_current 一致。
    fn check_issue(&self, issue: &Issue) -> StoreResult<()> {
        issue.check().map_err(StoreError)?;
        if issue.current
            && self.s.issues.values().any(|i| {
                i.id != issue.id && i.current && i.kind == issue.kind && i.subject == issue.subject
            })
        {
            return Err(StoreError(format!(
                "UNIQUE issues_current ({}, {})",
                issue.kind.as_str(),
                issue.subject
            )));
        }
        Ok(())
    }
}

impl MemState {
    /// 问题计数的增量（同 SQLite 的触发器）：issue_counts，以及 open 的 pending_proposals 问题对应资源的
    /// open_issues（资源没有基准行时不变，与 `UPDATE baselines ... WHERE asset_id = subject` 相同）。
    fn count_issue(&mut self, issue: &Issue, delta: i64) {
        *self
            .issue_counts
            .entry((issue.kind, issue.status))
            .or_default() += delta;
        if issue.kind == IssueKind::PendingProposals
            && issue.status == IssueStatus::Open
            && let IssueSubject::Asset(a) = &issue.subject
            && let Some(b) = self.baselines.get_mut(a)
        {
            b.open_issues = b
                .open_issues
                .checked_add_signed(delta)
                .expect("open_issues >= 0");
        }
    }

    /// 增量维护的计数与问题本身一致（每次提交时检查，对应 SQLite 的启动检查与 assert_counts_consistent）。
    fn check_issue_counters(&self) {
        let mut counts: BTreeMap<(IssueKind, IssueStatus), i64> = BTreeMap::new();
        let mut open: BTreeMap<&AssetId, u64> = BTreeMap::new();
        for i in self.issues.values() {
            *counts.entry((i.kind, i.status)).or_default() += 1;
            if i.kind == IssueKind::PendingProposals
                && i.status == IssueStatus::Open
                && let IssueSubject::Asset(a) = &i.subject
            {
                *open.entry(a).or_default() += 1;
            }
        }
        let stored: BTreeMap<_, _> = self
            .issue_counts
            .iter()
            .filter(|(_, n)| **n != 0)
            .map(|(k, n)| (*k, *n))
            .collect();
        assert_eq!(stored, counts, "issue_counts");
        for (asset, b) in &self.baselines {
            assert_eq!(
                b.open_issues,
                open.get(asset).copied().unwrap_or(0),
                "open_issues of {asset}"
            );
        }
    }
}

impl Tx for MemTx {
    fn commit(self: Box<Self>) -> StoreResult<()> {
        let mut g = self.shared.lock().unwrap();
        let s = self.s;
        s.check_issue_counters();
        s.check_batches();
        g.assets = s.assets;
        g.sources = s.sources;
        g.collections = s.collections;
        g.members = s.members;
        g.jobs = s.jobs;
        g.items = s.items;
        g.uploads = s.uploads;
        g.terms = s.terms;
        g.aliases = s.aliases;
        g.implications = s.implications;
        g.baselines = s.baselines;
        g.blobs = s.blobs;
        g.revisions = s.revisions;
        g.proposals = s.proposals;
        g.settings = s.settings;
        g.llm_providers = s.llm_providers;
        g.region_providers = s.region_providers;
        g.prompt_presets = s.prompt_presets;
        g.prompt_versions = s.prompt_versions;
        g.annotation_calls = s.annotation_calls;
        g.vocabularies = s.vocabularies;
        g.reference_terms = s.reference_terms;
        g.last_reference_term = s.last_reference_term;
        g.equivalence_groups = s.equivalence_groups;
        g.equivalence_members = s.equivalence_members;
        g.entities = s.entities;
        g.intrinsics = s.intrinsics;
        g.issues = s.issues;
        g.issue_counts = s.issue_counts;
        g.batches = s.batches;
        g.batch_members = s.batch_members;
        g.m3 = s.m3;
        Ok(())
    }

    fn asset_status(&mut self, id: &AssetId) -> StoreResult<Option<AssetStatus>> {
        Ok(self.s.assets.get(id).map(|(_, st)| *st))
    }

    fn insert_asset(&mut self, asset: &Asset) -> StoreResult<bool> {
        if self.s.assets.contains_key(&asset.id) {
            return Ok(false);
        }
        self.s
            .assets
            .insert(asset.id.clone(), (asset.clone(), AssetStatus::Active));
        Ok(true)
    }

    fn insert_source(&mut self, source: &Source) -> StoreResult<()> {
        self.s.sources.push(source.clone());
        Ok(())
    }

    fn set_asset_title(&mut self, id: &AssetId, title: &str) -> StoreResult<bool> {
        Ok(self
            .s
            .assets
            .get_mut(id)
            .map(|(a, _)| a.title = title.to_string())
            .is_some())
    }

    fn set_asset_status(
        &mut self,
        ids: &[AssetId],
        from: AssetStatus,
        to: AssetStatus,
        _at: Timestamp,
    ) -> StoreResult<Vec<AssetId>> {
        let mut changed = Vec::new();
        for id in ids {
            if let Some((_, st)) = self.s.assets.get_mut(id)
                && *st == from
            {
                *st = to;
                changed.push(id.clone());
            }
        }
        Ok(changed)
    }

    fn trashed_assets(&mut self) -> StoreResult<Vec<(AssetId, String)>> {
        Ok(self
            .s
            .assets
            .iter()
            .filter(|(_, (_, st))| *st == AssetStatus::Trashed)
            .map(|(id, (a, _))| (id.clone(), a.title.clone()))
            .collect())
    }

    fn delete_asset(&mut self, id: &AssetId) -> StoreResult<()> {
        // 与 SQLite 的 assets_batch_members_delete 触发器一致：成员行保留并脱离资源
        for m in self.s.batch_members.values_mut() {
            if &m.asset == id {
                m.detached = true;
            }
        }
        self.purge_dataset_rows(id);
        self.s.assets.remove(id);
        self.s.annotation_calls.retain(|(a, _), _| a != id);
        self.s.sources.retain(|s| &s.asset_id != id);
        self.s.members.retain(|(_, a)| a != id);
        self.s.baselines.remove(id);
        self.s.revisions.retain(|(a, _), _| a != id);
        self.s.proposals.retain(|_, p| &p.asset_id != id);
        let hashes: Vec<String> = self.s.blobs.keys().cloned().collect();
        for h in hashes {
            if !self.blob_referenced(&h) {
                self.s.blobs.remove(&h);
            }
        }
        Ok(())
    }

    fn asset_media(&mut self, id: &AssetId) -> StoreResult<Option<(MediaType, AssetStatus)>> {
        Ok(self.s.assets.get(id).map(|(a, st)| (a.media, *st)))
    }

    fn active_asset_titles(&mut self, ids: &[AssetId]) -> StoreResult<Vec<(AssetId, String)>> {
        Ok(ids
            .iter()
            .filter_map(|id| match self.s.assets.get(id) {
                Some((a, AssetStatus::Active)) => Some((id.clone(), a.title.clone())),
                _ => None,
            })
            .collect())
    }

    fn has_smart_collections(&mut self) -> StoreResult<bool> {
        Ok(self
            .s
            .collections
            .values()
            .any(|c| c.kind == CollectionKind::Smart))
    }

    fn collection(&mut self, id: CollectionId) -> StoreResult<Option<Collection>> {
        Ok(self.s.collections.get(&id).cloned())
    }

    fn collection_parents(&mut self) -> StoreResult<HashMap<CollectionId, Option<CollectionId>>> {
        Ok(self
            .s
            .collections
            .values()
            .map(|c| (c.id, c.parent_id))
            .collect())
    }

    fn insert_collection(&mut self, c: &Collection) -> StoreResult<()> {
        self.s.collections.insert(c.id, c.clone());
        Ok(())
    }

    fn update_collection(&mut self, c: &Collection) -> StoreResult<()> {
        self.s.collections.insert(c.id, c.clone());
        Ok(())
    }

    fn delete_collection(&mut self, id: CollectionId) -> StoreResult<()> {
        let mut doomed = vec![id];
        let mut i = 0;
        while i < doomed.len() {
            let parent = doomed[i];
            doomed.extend(
                self.s
                    .collections
                    .values()
                    .filter(|c| c.parent_id == Some(parent))
                    .map(|c| c.id),
            );
            i += 1;
        }
        for d in &doomed {
            self.s.collections.remove(d);
        }
        self.s.members.retain(|(c, _)| !doomed.contains(c));
        Ok(())
    }

    fn add_members(
        &mut self,
        id: CollectionId,
        assets: &[AssetId],
        _at: Timestamp,
    ) -> StoreResult<Vec<AssetId>> {
        let mut added = Vec::new();
        for a in assets {
            if self.s.assets.contains_key(a) && self.s.members.insert((id, a.clone())) {
                added.push(a.clone());
            }
        }
        Ok(added)
    }

    fn remove_members(
        &mut self,
        id: CollectionId,
        assets: &[AssetId],
    ) -> StoreResult<Vec<AssetId>> {
        Ok(assets
            .iter()
            .filter(|a| self.s.members.remove(&(id, (*a).clone())))
            .cloned()
            .collect())
    }

    fn insert_job(&mut self, job: &Job) -> StoreResult<()> {
        self.s.jobs.insert(job.id, job.clone());
        Ok(())
    }

    fn job(&mut self, id: JobId) -> StoreResult<Option<Job>> {
        Ok(self.s.jobs.get(&id).cloned())
    }

    fn update_job(&mut self, job: &Job) -> StoreResult<()> {
        self.s.jobs.insert(job.id, job.clone());
        Ok(())
    }

    fn jobs_with_status(&mut self, status: JobStatus) -> StoreResult<Vec<Job>> {
        Ok(self
            .s
            .jobs
            .values()
            .filter(|j| j.status == status)
            .cloned()
            .collect())
    }

    fn runnable_jobs(&mut self) -> StoreResult<Vec<Job>> {
        let mut jobs: Vec<Job> = self
            .s
            .jobs
            .values()
            .filter(|j| j.status == JobStatus::Queued && !j.held)
            .cloned()
            .collect();
        jobs.sort_by_key(|j| (j.created_at, j.id));
        Ok(jobs)
    }

    fn delete_job(&mut self, id: JobId) -> StoreResult<()> {
        for r in self.s.m3.runs.iter_mut().filter(|r| r.job == Some(id)) {
            r.job = None;
        }
        for e in self.s.m3.exports.values_mut().filter(|e| e.job == Some(id)) {
            e.job = None;
        }
        self.s.jobs.remove(&id);
        self.s.items.remove(&id);
        self.s.uploads.retain(|_, u| u.job_id != id);
        Ok(())
    }

    fn insert_items(&mut self, job: JobId, items: &[JobItem]) -> StoreResult<u64> {
        let list = self.s.items.entry(job).or_default();
        let mut n = 0;
        for item in items {
            if !list.iter().any(|i| i.item.key == item.key) {
                list.push(MemItem {
                    item: item.clone(),
                    status: ItemStatus::Pending,
                    error: None,
                    asset_id: None,
                });
                n += 1;
            }
        }
        Ok(n)
    }

    fn next_pending_item(&mut self, job: JobId) -> StoreResult<Option<JobItem>> {
        Ok(self
            .s
            .items
            .get(&job)
            .and_then(|l| l.iter().find(|i| i.status == ItemStatus::Pending))
            .map(|i| i.item.clone()))
    }

    fn set_item_result(&mut self, job: JobId, key: &str, result: &ItemResult) -> StoreResult<()> {
        let item = self
            .s
            .items
            .get_mut(&job)
            .and_then(|l| l.iter_mut().find(|i| i.item.key == key))
            .expect("item exists");
        item.status = result.status();
        item.error = match result {
            ItemResult::Failed(e) => Some(e.clone()),
            _ => None,
        };
        item.asset_id = match result {
            ItemResult::Done { asset_id, .. } => asset_id.clone(),
            _ => None,
        };
        Ok(())
    }

    fn reset_failed_items(&mut self, job: JobId) -> StoreResult<u64> {
        let Some(kind) = self.s.jobs.get(&job).map(Job::kind) else {
            return Ok(0);
        };
        let mut n = 0;
        for item in self.s.items.entry(job).or_default() {
            let retryable = item
                .error
                .as_ref()
                .is_none_or(|e| item_error_retryable(kind, e.code));
            if item.status == ItemStatus::Failed && retryable {
                item.status = ItemStatus::Pending;
                item.error = None;
                n += 1;
            }
        }
        Ok(n)
    }

    fn item_states(&mut self, job: JobId) -> StoreResult<Vec<ItemState>> {
        Ok(self
            .s
            .items
            .get(&job)
            .map(|l| {
                l.iter()
                    .map(|i| ItemState {
                        key: i.item.key.clone(),
                        status: i.status,
                        error: i.error.as_ref().map(|e| e.code),
                    })
                    .collect()
            })
            .unwrap_or_default())
    }

    fn skip_pending_items(&mut self, job: JobId) -> StoreResult<u64> {
        Ok(self.set_status_where(job, ItemStatus::Pending, ItemStatus::Skipped))
    }

    fn reset_skipped_items(&mut self, job: JobId) -> StoreResult<u64> {
        Ok(self.set_status_where(job, ItemStatus::Skipped, ItemStatus::Pending))
    }

    fn reset_done_item(&mut self, job: JobId, key: &str) -> StoreResult<bool> {
        let Some(item) = self.s.items.get_mut(&job).and_then(|l| {
            l.iter_mut()
                .find(|i| i.item.key == key && i.status == ItemStatus::Done)
        }) else {
            return Ok(false);
        };
        item.status = ItemStatus::Pending;
        item.error = None;
        item.asset_id = None;
        Ok(true)
    }

    fn item_count(&mut self, job: JobId) -> StoreResult<u64> {
        Ok(self.s.items.get(&job).map_or(0, |l| l.len() as u64))
    }

    fn next_pending_items(&mut self, job: JobId, limit: usize) -> StoreResult<Vec<JobItem>> {
        Ok(self
            .s
            .items
            .get(&job)
            .map(|l| {
                l.iter()
                    .filter(|i| i.status == ItemStatus::Pending)
                    .take(limit)
                    .map(|i| i.item.clone())
                    .collect()
            })
            .unwrap_or_default())
    }

    fn insert_upload(&mut self, session: &UploadSession) -> StoreResult<()> {
        self.s.uploads.insert(session.id, session.clone());
        Ok(())
    }

    fn upload(&mut self, id: UploadSessionId) -> StoreResult<Option<UploadSession>> {
        Ok(self.s.uploads.get(&id).cloned())
    }

    fn update_upload(&mut self, session: &UploadSession) -> StoreResult<()> {
        self.s.uploads.insert(session.id, session.clone());
        Ok(())
    }

    fn open_uploads(&mut self) -> StoreResult<Vec<UploadSession>> {
        Ok(self
            .s
            .uploads
            .values()
            .filter(|u| u.state == UploadState::Open)
            .cloned()
            .collect())
    }

    fn term(&mut self, id: TermId) -> StoreResult<Option<TermRecord>> {
        Ok(self.s.terms.get(&id).cloned())
    }

    fn term_by_name(&mut self, name: &str) -> StoreResult<Option<TermRecord>> {
        Ok(self.s.terms.values().find(|t| t.name == name).cloned())
    }

    fn term_by_alias(&mut self, alias: &str) -> StoreResult<Option<TermRecord>> {
        Ok(self
            .s
            .aliases
            .get(alias)
            .and_then(|id| self.s.terms.get(id))
            .cloned())
    }

    fn terms_by_near_key(&mut self, key: &str) -> StoreResult<Vec<(TermRecord, Option<String>)>> {
        let mut out: Vec<(TermRecord, Option<String>)> = self
            .s
            .terms
            .values()
            .filter(|t| near_key(&t.name) == key)
            .map(|t| (t.clone(), None))
            .collect();
        for (alias, id) in &self.s.aliases {
            if near_key(alias) == key {
                out.push((self.s.terms[id].clone(), Some(alias.clone())));
            }
        }
        Ok(out)
    }

    fn insert_term(
        &mut self,
        name: &str,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<TermId> {
        assert!(
            !self.s.terms.values().any(|t| t.name == name),
            "duplicate term name {name}"
        );
        let id = TermId(self.s.terms.keys().next_back().map_or(1, |t| t.0 + 1));
        let mut traits = traits.to_vec();
        traits.sort();
        traits.dedup();
        let localizable = descrit_domain::default_localizable(name, category, &traits);
        self.s.terms.insert(
            id,
            TermRecord {
                id,
                name: name.to_string(),
                category,
                traits,
                deprecated: false,
                replaced_by: None,
                mirror_of: None,
                entity: None,
                localizable,
                localizable_manual: false,
            },
        );
        Ok(id)
    }

    fn update_term(
        &mut self,
        id: TermId,
        category: TermCategory,
        traits: &[TermTrait],
    ) -> StoreResult<()> {
        if let Some(t) = self.s.terms.get_mut(&id) {
            t.category = category;
            let mut traits = traits.to_vec();
            traits.sort();
            traits.dedup();
            t.traits = traits;
            if !t.localizable_manual {
                t.localizable = descrit_domain::default_localizable(&t.name, t.category, &t.traits);
            }
        }
        Ok(())
    }

    fn set_term_localizable(&mut self, id: TermId, value: Option<bool>) -> StoreResult<()> {
        if let Some(t) = self.s.terms.get_mut(&id) {
            match value {
                Some(v) => {
                    t.localizable = v;
                    t.localizable_manual = true;
                }
                None => {
                    t.localizable =
                        descrit_domain::default_localizable(&t.name, t.category, &t.traits);
                    t.localizable_manual = false;
                }
            }
        }
        Ok(())
    }

    fn term_aliases(&mut self, id: TermId) -> StoreResult<Vec<String>> {
        Ok(self
            .s
            .aliases
            .iter()
            .filter(|(_, t)| **t == id)
            .map(|(a, _)| a.clone())
            .collect())
    }

    fn insert_alias(&mut self, alias: &str, term: TermId) -> StoreResult<()> {
        assert!(
            self.s.aliases.insert(alias.to_string(), term).is_none(),
            "duplicate alias {alias}"
        );
        Ok(())
    }

    fn delete_alias(&mut self, alias: &str, term: TermId) -> StoreResult<bool> {
        if self.s.aliases.get(alias) == Some(&term) {
            self.s.aliases.remove(alias);
            return Ok(true);
        }
        Ok(false)
    }

    fn set_implications(&mut self, term: TermId, implied: &[TermId]) -> StoreResult<()> {
        self.s.implications.retain(|(t, _)| *t != term);
        for i in implied {
            self.s.implications.insert((term, *i));
        }
        Ok(())
    }

    fn implied_terms(&mut self, term: TermId) -> StoreResult<Vec<TermId>> {
        Ok(self
            .s
            .implications
            .iter()
            .filter(|(from, _)| *from == term)
            .map(|(_, to)| *to)
            .collect())
    }

    fn set_term_deprecation(&mut self, id: TermId, deprecation: Deprecation) -> StoreResult<()> {
        // 与 SQLite 的外键与 CHECK 相同
        if let Some(r) = deprecation.replaced_by {
            if !self.s.terms.contains_key(&r) {
                return Err(StoreError(format!("FOREIGN KEY: term {r} does not exist")));
            }
            if r == id || !deprecation.deprecated {
                return Err(StoreError(format!(
                    "CHECK constraint failed: replaced_by of term {id}"
                )));
            }
        }
        if let Some(t) = self.s.terms.get_mut(&id) {
            t.deprecated = deprecation.deprecated;
            t.replaced_by = deprecation.replaced_by;
        }
        Ok(())
    }

    fn terms_replaced_by(&mut self, id: TermId) -> StoreResult<Vec<TermId>> {
        Ok(self
            .s
            .terms
            .values()
            .filter(|t| t.replaced_by == Some(id))
            .map(|t| t.id)
            .collect())
    }

    fn set_term_mirror(&mut self, id: TermId, mirror_of: Option<TermId>) -> StoreResult<()> {
        // 与 SQLite 的外键、CHECK 与部分唯一索引 terms_mirror 相同
        if let Some(m) = mirror_of {
            if !self.s.terms.contains_key(&m) {
                return Err(StoreError(format!("FOREIGN KEY: term {m} does not exist")));
            }
            if m == id {
                return Err(StoreError(format!(
                    "CHECK constraint failed: mirror_of of term {id}"
                )));
            }
            if self
                .s
                .terms
                .values()
                .any(|t| t.id != id && t.mirror_of == Some(m))
            {
                return Err(StoreError(format!("UNIQUE terms.mirror_of {m}")));
            }
        }
        if let Some(t) = self.s.terms.get_mut(&id) {
            t.mirror_of = mirror_of;
        }
        Ok(())
    }

    fn unknown_terms(&mut self) -> StoreResult<Vec<TermRecord>> {
        Ok(self
            .s
            .terms
            .values()
            .filter(|t| t.category == TermCategory::Unknown)
            .cloned()
            .collect())
    }

    fn term_usage(&mut self, id: TermId) -> StoreResult<u64> {
        Ok(self
            .s
            .baselines
            .values()
            .filter(|b| b.term_ids.contains(&id))
            .count() as u64)
    }

    fn reference_vocabularies(&mut self) -> StoreResult<Vec<ReferenceVocabularyRecord>> {
        let mut v: Vec<_> = self.s.vocabularies.values().cloned().collect();
        v.sort_by_key(|x| (x.priority, x.id));
        Ok(v)
    }

    fn reference_vocabulary(
        &mut self,
        id: VocabularyId,
    ) -> StoreResult<Option<ReferenceVocabularyRecord>> {
        Ok(self.s.vocabularies.get(&id).cloned())
    }

    fn insert_reference_vocabulary(&mut self, v: &ReferenceVocabularyRecord) -> StoreResult<()> {
        if self.s.fail_vocabulary.as_deref() == Some(v.name.as_str()) {
            return Err(StoreError(format!("injected failure for {}", v.name)));
        }
        // 与 SQLite 相同：ID 与名称唯一，每个模型至多一个
        if self.s.vocabularies.contains_key(&v.id) {
            return Err(StoreError(format!("UNIQUE vocabulary_id {}", v.id)));
        }
        self.check_vocabulary_unique(v)?;
        self.s.vocabularies.insert(v.id, v.clone());
        Ok(())
    }

    fn update_reference_vocabulary(&mut self, v: &ReferenceVocabularyRecord) -> StoreResult<()> {
        if self.s.fail_vocabulary.as_deref() == Some(v.name.as_str()) {
            return Err(StoreError(format!("injected failure for {}", v.name)));
        }
        let Some(old) = self.s.vocabularies.get(&v.id) else {
            return Err(StoreError(format!(
                "reference vocabulary {} does not exist",
                v.id
            )));
        };
        // 来源不可修改（SQLite 的 UPDATE 不写这些列）
        let merged = ReferenceVocabularyRecord {
            origin: old.origin.clone(),
            created_at: old.created_at,
            ..v.clone()
        };
        self.check_vocabulary_unique(&merged)?;
        self.s.vocabularies.insert(v.id, merged);
        Ok(())
    }

    fn delete_reference_vocabulary(&mut self, id: VocabularyId) -> StoreResult<()> {
        if !self.s.vocabularies.contains_key(&id) {
            return Err(StoreError(format!(
                "reference vocabulary {id} does not exist"
            )));
        }
        let ids: Vec<ReferenceTermId> = self
            .s
            .reference_terms
            .values()
            .filter(|t| t.vocabulary == id)
            .map(|t| t.id)
            .collect();
        self.delete_reference_terms(&ids)?;
        self.s.vocabularies.remove(&id);
        Ok(())
    }

    fn insert_reference_terms(
        &mut self,
        vocabulary: VocabularyId,
        terms: &[ReferenceTermInput],
    ) -> StoreResult<()> {
        if !self.s.vocabularies.contains_key(&vocabulary) {
            return Err(StoreError(format!(
                "reference vocabulary {vocabulary} does not exist"
            )));
        }
        // 与 SQLite 相同：次数按 64 位有符号整数存储，超出时不写入任何行
        if let Some(c) = terms
            .iter()
            .filter_map(|t| t.count)
            .find(|c| i64::try_from(*c).is_err())
        {
            return Err(StoreError(format!(
                "reference term count {c} is out of range"
            )));
        }
        let mut names: HashSet<String> = self
            .s
            .reference_terms
            .values()
            .filter(|t| t.vocabulary == vocabulary)
            .map(|t| t.name.clone())
            .collect();
        for t in terms {
            if !names.insert(t.name.clone()) {
                return Err(StoreError(format!(
                    "UNIQUE reference_terms.vrid, reference_terms.name: {}",
                    t.name
                )));
            }
            self.s.last_reference_term += 1;
            let id = ReferenceTermId(self.s.last_reference_term);
            self.s.reference_terms.insert(
                id,
                ReferenceTermRecord {
                    id,
                    vocabulary,
                    name: t.name.clone(),
                    source_category: t.source_category.clone(),
                    count: t.count,
                },
            );
        }
        Ok(())
    }

    fn reference_terms_of(
        &mut self,
        vocabulary: VocabularyId,
    ) -> StoreResult<Vec<ReferenceTermRecord>> {
        Ok(self
            .s
            .reference_terms
            .values()
            .filter(|t| t.vocabulary == vocabulary)
            .cloned()
            .collect())
    }

    fn reference_term(&mut self, id: ReferenceTermId) -> StoreResult<Option<ReferenceTermRecord>> {
        Ok(self.s.reference_terms.get(&id).cloned())
    }

    fn update_reference_term(
        &mut self,
        id: ReferenceTermId,
        source_category: &str,
        count: Option<u64>,
    ) -> StoreResult<()> {
        if let Some(c) = count.filter(|c| i64::try_from(*c).is_err()) {
            return Err(StoreError(format!(
                "reference term count {c} is out of range"
            )));
        }
        if let Some(t) = self.s.reference_terms.get_mut(&id) {
            t.source_category = source_category.to_string();
            t.count = count;
        }
        Ok(())
    }

    fn delete_reference_terms(&mut self, ids: &[ReferenceTermId]) -> StoreResult<()> {
        // 外键：被等价成员引用的参考词条不能删除
        if let Some(id) = ids.iter().find(|id| {
            self.s
                .equivalence_members
                .contains_key(&MemberRef::Reference(**id))
        }) {
            return Err(StoreError(format!(
                "FOREIGN KEY constraint failed: reference term {id} is an equivalence member"
            )));
        }
        for id in ids {
            self.s.reference_terms.remove(id);
        }
        Ok(())
    }

    fn reference_terms_named(
        &mut self,
        name: &str,
        vocabularies: &[VocabularyId],
    ) -> StoreResult<Vec<ReferenceTermRecord>> {
        Ok(self
            .s
            .reference_terms
            .values()
            .filter(|t| t.name == name && vocabularies.contains(&t.vocabulary))
            .cloned()
            .collect())
    }

    fn unknown_term_references(
        &mut self,
        vocabularies: &[VocabularyId],
    ) -> StoreResult<Vec<(TermId, ReferenceTermRecord)>> {
        let mut out = Vec::new();
        for t in self.s.terms.values() {
            if t.category != TermCategory::Unknown {
                continue;
            }
            for r in self.s.reference_terms.values() {
                if r.name == t.name && vocabularies.contains(&r.vocabulary) {
                    out.push((t.id, r.clone()));
                }
            }
        }
        Ok(out)
    }

    fn equivalence_group_of(
        &mut self,
        member: MemberRef,
    ) -> StoreResult<Option<EquivalenceGroupId>> {
        Ok(self.s.equivalence_members.get(&member).copied())
    }

    fn equivalence_members(&mut self, group: EquivalenceGroupId) -> StoreResult<Vec<MemberRef>> {
        Ok(self
            .s
            .equivalence_members
            .iter()
            .filter(|(_, g)| **g == group)
            .map(|(m, _)| *m)
            .collect())
    }

    fn insert_equivalence_group(
        &mut self,
        group: EquivalenceGroupId,
        at: Timestamp,
    ) -> StoreResult<()> {
        if self.s.equivalence_groups.insert(group, at).is_some() {
            return Err(StoreError(format!(
                "UNIQUE equivalence_groups.group_id {group}"
            )));
        }
        Ok(())
    }

    fn insert_equivalence_member(
        &mut self,
        group: EquivalenceGroupId,
        member: MemberRef,
    ) -> StoreResult<()> {
        if !self.s.equivalence_groups.contains_key(&group) {
            return Err(StoreError(format!(
                "FOREIGN KEY: group {group} does not exist"
            )));
        }
        if self.s.equivalence_members.contains_key(&member) {
            return Err(StoreError(format!(
                "UNIQUE: {member:?} is already in a group"
            )));
        }
        match member {
            MemberRef::Library(t) if !self.s.terms.contains_key(&t) => {
                return Err(StoreError(format!("FOREIGN KEY: term {t} does not exist")));
            }
            MemberRef::Library(_) => {}
            MemberRef::Reference(r) => {
                let Some(vocabulary) = self.s.reference_terms.get(&r).map(|x| x.vocabulary) else {
                    return Err(StoreError(format!(
                        "equivalence member {member:?} does not exist"
                    )));
                };
                // 部分唯一索引 (group_id, vrid)：每个参考词库在一组中至多一个成员
                let taken = self.s.equivalence_members.iter().any(|(m, g)| {
                    *g == group
                        && matches!(m, MemberRef::Reference(x)
                            if self.s.reference_terms[x].vocabulary == vocabulary)
                });
                if taken {
                    return Err(StoreError(format!(
                        "UNIQUE equivalence_members.group_id, equivalence_members.vrid: {vocabulary}"
                    )));
                }
            }
        }
        self.s.equivalence_members.insert(member, group);
        Ok(())
    }

    fn delete_equivalence_member(&mut self, member: MemberRef) -> StoreResult<bool> {
        Ok(self.s.equivalence_members.remove(&member).is_some())
    }

    fn touch_equivalence_group(
        &mut self,
        group: EquivalenceGroupId,
        at: Timestamp,
    ) -> StoreResult<()> {
        if let Some(t) = self.s.equivalence_groups.get_mut(&group) {
            *t = at;
        }
        Ok(())
    }

    fn delete_equivalence_group(&mut self, group: EquivalenceGroupId) -> StoreResult<()> {
        if self.s.equivalence_members.values().any(|g| *g == group) {
            return Err(StoreError(format!(
                "FOREIGN KEY constraint failed: group {group} still has members"
            )));
        }
        self.s.equivalence_groups.remove(&group);
        Ok(())
    }

    fn library_equivalents(&mut self, reference: ReferenceTermId) -> StoreResult<Vec<TermRecord>> {
        let Some(group) = self
            .s
            .equivalence_members
            .get(&MemberRef::Reference(reference))
        else {
            return Ok(Vec::new());
        };
        let mut out: Vec<TermRecord> = self
            .s
            .equivalence_members
            .iter()
            .filter_map(|(m, g)| match m {
                MemberRef::Library(t) if g == group => self.s.terms.get(t).cloned(),
                _ => None,
            })
            .collect();
        out.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(out)
    }

    fn equivalence_members_in(
        &mut self,
        vocabulary: VocabularyId,
    ) -> StoreResult<Vec<ReferenceTermId>> {
        Ok(self
            .s
            .equivalence_members
            .keys()
            .filter_map(|m| match m {
                MemberRef::Reference(r)
                    if self.s.reference_terms.get(r).map(|x| x.vocabulary) == Some(vocabulary) =>
                {
                    Some(*r)
                }
                _ => None,
            })
            .collect())
    }

    fn entity(&mut self, id: EntityId) -> StoreResult<Option<EntityRecord>> {
        Ok(self.s.entities.get(&id).cloned())
    }

    fn entity_named(&mut self, kind: EntityKind, name: &str) -> StoreResult<Option<EntityRecord>> {
        Ok(self
            .s
            .entities
            .values()
            .find(|e| e.kind == kind && e.name == name)
            .cloned())
    }

    fn insert_entity(&mut self, entity: &EntityRecord) -> StoreResult<()> {
        if self.s.entities.contains_key(&entity.id) {
            return Err(StoreError(format!(
                "UNIQUE entities.entity_id {}",
                entity.id
            )));
        }
        self.check_entity_name(entity)?;
        self.s.entities.insert(entity.id, entity.clone());
        Ok(())
    }

    fn update_entity(&mut self, entity: &EntityRecord) -> StoreResult<()> {
        self.check_entity_name(entity)?;
        if let Some(e) = self.s.entities.get_mut(&entity.id) {
            e.name = entity.name.clone();
            e.note = entity.note.clone();
            e.updated_at = entity.updated_at;
        }
        Ok(())
    }

    fn delete_entity(&mut self, id: EntityId) -> StoreResult<()> {
        // 与 SQLite 的外键相同：仍被身份词条或固有属性引用时失败
        if self.s.terms.values().any(|t| t.entity == Some(id))
            || self.s.intrinsics.iter().any(|(e, _)| *e == id)
        {
            return Err(StoreError(format!(
                "FOREIGN KEY constraint failed: entity {id} is still referenced"
            )));
        }
        self.s.entities.remove(&id);
        Ok(())
    }

    fn entity_terms(&mut self, id: EntityId) -> StoreResult<Vec<TermId>> {
        Ok(self
            .s
            .terms
            .values()
            .filter(|t| t.entity == Some(id))
            .map(|t| t.id)
            .collect())
    }

    fn set_term_entity(&mut self, term: TermId, entity: Option<EntityId>) -> StoreResult<()> {
        if let Some(e) = entity
            && !self.s.entities.contains_key(&e)
        {
            return Err(StoreError(format!(
                "FOREIGN KEY: entity {e} does not exist"
            )));
        }
        if let Some(t) = self.s.terms.get_mut(&term) {
            t.entity = entity;
        }
        Ok(())
    }

    fn entity_intrinsics(&mut self, id: EntityId) -> StoreResult<Vec<TermId>> {
        Ok(self
            .s
            .intrinsics
            .iter()
            .filter(|(e, _)| *e == id)
            .map(|(_, t)| *t)
            .collect())
    }

    fn set_entity_intrinsics(&mut self, id: EntityId, terms: &[TermId]) -> StoreResult<()> {
        // 与 SQLite 的外键与主键相同
        if !terms.is_empty() && !self.s.entities.contains_key(&id) {
            return Err(StoreError(format!(
                "FOREIGN KEY: entity {id} does not exist"
            )));
        }
        let mut seen = BTreeSet::new();
        for t in terms {
            if !self.s.terms.contains_key(t) {
                return Err(StoreError(format!("FOREIGN KEY: term {t} does not exist")));
            }
            if !seen.insert(*t) {
                return Err(StoreError(format!("UNIQUE entity_intrinsics ({id}, {t})")));
            }
        }
        self.s.intrinsics.retain(|(e, _)| *e != id);
        self.s.intrinsics.extend(terms.iter().map(|t| (id, *t)));
        Ok(())
    }

    fn issue(&mut self, id: IssueId) -> StoreResult<Option<Issue>> {
        Ok(self.s.issues.get(&id).cloned())
    }

    fn current_issue(
        &mut self,
        kind: IssueKind,
        subject: &IssueSubject,
    ) -> StoreResult<Option<Issue>> {
        Ok(self
            .s
            .issues
            .values()
            .find(|i| i.current && i.kind == kind && &i.subject == subject)
            .cloned())
    }

    fn insert_issue(&mut self, issue: &Issue) -> StoreResult<()> {
        if self.s.issues.contains_key(&issue.id) {
            return Err(StoreError(format!("UNIQUE issues.issue_id {}", issue.id)));
        }
        self.check_issue(issue)?;
        self.s.count_issue(issue, 1);
        self.s.issues.insert(issue.id, issue.clone());
        Ok(())
    }

    fn update_issue(&mut self, issue: &Issue) -> StoreResult<()> {
        let Some(old) = self.s.issues.get(&issue.id).cloned() else {
            return Ok(());
        };
        // 与 SQLite 的 UPDATE 相同：类型、主题、快照与创建时间不变
        let next = Issue {
            status: issue.status,
            current: issue.current,
            resolved_by: issue.resolved_by,
            updated_at: issue.updated_at,
            closed_at: issue.closed_at,
            ..old.clone()
        };
        self.check_issue(&next)?;
        self.s.count_issue(&old, -1);
        self.s.count_issue(&next, 1);
        self.s.issues.insert(issue.id, next);
        Ok(())
    }

    fn issues_with_status(
        &mut self,
        kinds: &[IssueKind],
        status: IssueStatus,
    ) -> StoreResult<Vec<Issue>> {
        let mut out: Vec<Issue> = self
            .s
            .issues
            .values()
            .filter(|i| i.status == status && (kinds.is_empty() || kinds.contains(&i.kind)))
            .cloned()
            .collect();
        out.sort_by_key(|i| (i.created_at, i.id));
        Ok(out)
    }

    fn delete_issues_of(&mut self, kind: IssueKind, subject: &IssueSubject) -> StoreResult<u64> {
        let ids: Vec<IssueId> = self
            .s
            .issues
            .values()
            .filter(|i| i.kind == kind && &i.subject == subject)
            .map(|i| i.id)
            .collect();
        for id in &ids {
            let old = self.s.issues.remove(id).expect("listed");
            self.s.count_issue(&old, -1);
        }
        Ok(ids.len() as u64)
    }

    fn insert_baseline(&mut self, asset: &AssetId, content_hash: &str) -> StoreResult<()> {
        // 与 SQLite 相同：资源必须存在，且还没有基准行
        if !self.s.assets.contains_key(asset) || self.s.baselines.contains_key(asset) {
            return Err(StoreError(format!(
                "baseline for asset {asset}: the asset does not exist or already has one"
            )));
        }
        self.s.baselines.insert(
            asset.clone(),
            MemBaseline {
                revision: 0,
                review_state: ReviewState::Empty,
                protected: false,
                content_hash: content_hash.to_string(),
                updated_at: None,
                term_ids: Vec::new(),
                item_terms: Vec::new(),
                open_issues: 0,
                review_batch: None,
            },
        );
        Ok(())
    }

    fn baseline(&mut self, asset: &AssetId) -> StoreResult<Option<BaselineRecord>> {
        let Some(b) = self.s.baselines.get(asset) else {
            return Ok(None);
        };
        let (a, status) = &self.s.assets[asset];
        Ok(Some(BaselineRecord {
            asset_id: asset.clone(),
            status: *status,
            reference_size: ReferenceSize {
                width: a.width,
                height: a.height,
            },
            revision: b.revision,
            review_state: b.review_state,
            protected: b.protected,
            content_hash: b.content_hash.clone(),
            updated_at: b.updated_at,
            open_batch: self.s.open_batch_of(asset),
            review_batch: b.review_batch,
        }))
    }

    fn insert_blob(&mut self, hash: &str, body: &str) -> StoreResult<()> {
        self.s
            .blobs
            .entry(hash.to_string())
            .or_insert_with(|| body.to_string());
        Ok(())
    }

    fn blob(&mut self, hash: &str) -> StoreResult<Option<String>> {
        Ok(self.s.blobs.get(hash).cloned())
    }

    fn delete_unreferenced_blob(&mut self, hash: &str) -> StoreResult<bool> {
        Ok(!self.blob_referenced(hash) && self.s.blobs.remove(hash).is_some())
    }

    fn revision(&mut self, asset: &AssetId, revision: u64) -> StoreResult<Option<RevisionRecord>> {
        Ok(self.s.revisions.get(&(asset.clone(), revision)).cloned())
    }

    fn insert_revision(&mut self, revision: &RevisionRecord) -> StoreResult<()> {
        let key = (revision.asset_id.clone(), revision.revision);
        assert!(
            self.s.revisions.insert(key, revision.clone()).is_none(),
            "duplicate revision"
        );
        Ok(())
    }

    fn write_baseline(&mut self, w: &BaselineWrite) -> StoreResult<()> {
        assert!(self.s.blobs.contains_key(&w.content_hash), "blob first");
        // 与 SQLite 一样只改基准的列：open_issues 由问题维护；review_batch 只在新状态仍是 sampled 时保留
        let old = self.s.baselines.get(&w.asset_id);
        let open_issues = old.map_or(0, |b| b.open_issues);
        let review_batch = old
            .and_then(|b| b.review_batch)
            .filter(|_| w.review_state == ReviewState::Sampled);
        if w.protected && w.review_state != ReviewState::Draft {
            return Err(StoreError("CHECK protected only for draft".into()));
        }
        self.s.baselines.insert(
            w.asset_id.clone(),
            MemBaseline {
                revision: w.revision,
                review_state: w.review_state,
                protected: w.protected,
                content_hash: w.content_hash.clone(),
                updated_at: Some(w.updated_at),
                term_ids: w.term_ids.clone(),
                item_terms: w.item_terms.clone(),
                open_issues,
                review_batch,
            },
        );
        Ok(())
    }

    fn set_baseline_state(&mut self, st: &BaselineState) -> StoreResult<()> {
        // 与 SQLite 的 CHECK 与外键一致
        if st.protected && st.review_state != ReviewState::Draft {
            return Err(StoreError("CHECK protected only for draft".into()));
        }
        if st.review_batch.is_some() && st.review_state != ReviewState::Sampled {
            return Err(StoreError("CHECK review_batch_id only for sampled".into()));
        }
        if let Some(b) = st.review_batch
            && !self.s.batches.contains_key(&b)
        {
            return Err(StoreError(format!("FOREIGN KEY review_batch_id {b}")));
        }
        let b = self
            .s
            .baselines
            .get_mut(&st.asset_id)
            .ok_or_else(|| StoreError(format!("baseline of {} does not exist", st.asset_id)))?;
        b.revision = st.revision;
        b.review_state = st.review_state;
        b.protected = st.protected;
        b.review_batch = st.review_batch;
        b.updated_at = Some(st.updated_at);
        Ok(())
    }

    fn entry_candidates(&mut self, ids: &[AssetId]) -> StoreResult<Vec<EntryCandidate>> {
        let open = self.s.open_memberships();
        Ok(ids
            .iter()
            .filter_map(|id| {
                let b = self.s.baselines.get(id)?;
                let (_, status) = self.s.assets.get(id)?;
                Some(EntryCandidate {
                    asset_id: id.clone(),
                    status: *status,
                    review_state: b.review_state,
                    revision: b.revision,
                    content_hash: b.content_hash.clone(),
                    protected: b.protected,
                    open_batch: open.get(id).copied(),
                })
            })
            .collect())
    }

    fn insert_review_batch(&mut self, batch: &ReviewBatchRecord) -> StoreResult<()> {
        if self.s.batches.contains_key(&batch.id) {
            return Err(StoreError(format!("UNIQUE review_batches {}", batch.id)));
        }
        if batch.decided_at.is_some() != batch.decided_excluded.is_some()
            || batch.decided_excluded.is_some_and(|n| n > 0)
        {
            return Err(StoreError(format!(
                "CHECK decided_excluded of review batch {}",
                batch.id
            )));
        }
        self.s.batches.insert(
            batch.id,
            ReviewBatchRecord {
                counts: BatchCounters::default(),
                ..batch.clone()
            },
        );
        Ok(())
    }

    fn review_batch(&mut self, id: BatchId) -> StoreResult<Option<ReviewBatchRecord>> {
        Ok(self.s.batches.get(&id).map(|b| ReviewBatchRecord {
            counts: self.s.batch_counters(id),
            ..b.clone()
        }))
    }

    fn update_review_batch(&mut self, batch: &ReviewBatchRecord) -> StoreResult<()> {
        if !self.s.batches.contains_key(&batch.id) {
            return Err(StoreError(format!(
                "review batch {} does not exist",
                batch.id
            )));
        }
        // 与 SQLite 的 CHECK 相同：decided_excluded 恰好在 decided_at 有值时有值，且不超过 pending
        if batch.decided_at.is_some() != batch.decided_excluded.is_some()
            || batch
                .decided_excluded
                .is_some_and(|n| n > self.s.batch_counters(batch.id).pending)
        {
            return Err(StoreError(format!(
                "CHECK decided_excluded of review batch {}",
                batch.id
            )));
        }
        let b = self.s.batches.get_mut(&batch.id).expect("checked above");
        b.status = batch.status;
        b.job_id = batch.job_id;
        b.decided_at = batch.decided_at;
        b.closed_at = batch.closed_at;
        b.decided_excluded = batch.decided_excluded;
        Ok(())
    }

    fn insert_batch_members(&mut self, members: &[BatchMemberRecord]) -> StoreResult<()> {
        // 与 SQLite 的保存点一致：出错时这次调用什么都不写
        let saved = self.s.batch_members.clone();
        let result = self.insert_members(members);
        if result.is_err() {
            self.s.batch_members = saved;
        }
        result
    }

    fn batch_member(
        &mut self,
        batch: BatchId,
        asset: &AssetId,
    ) -> StoreResult<Option<BatchMemberRecord>> {
        Ok(self.s.batch_members.get(&(batch, asset.clone())).cloned())
    }

    fn update_batch_member(&mut self, member: &BatchMemberRecord) -> StoreResult<()> {
        check_member(member)?;
        let m = self
            .s
            .batch_members
            .get_mut(&(member.batch, member.asset.clone()))
            .ok_or_else(|| {
                StoreError(format!(
                    "batch member ({}, {}) does not exist",
                    member.batch, member.asset
                ))
            })?;
        // 与 SQLite 的 batch_members_detached 触发器一致：脱离的成员只能把升级结果从无改为 skipped
        if m.detached
            && (member.verdict != m.verdict
                || member.verdict_revision != m.verdict_revision
                || member.defect != m.defect
                || member.entry_revision != m.entry_revision
                || member.entry_hash != m.entry_hash
                || (member.promotion != m.promotion
                    && !(m.promotion.is_none() && member.promotion == Some(Promotion::Skipped))))
        {
            return Err(StoreError(format!(
                "batch member ({}, {}) is detached (its asset was purged)",
                member.batch, member.asset
            )));
        }
        m.entry_revision = member.entry_revision;
        m.entry_hash = member.entry_hash.clone();
        m.verdict = member.verdict;
        m.verdict_revision = member.verdict_revision;
        m.promotion = member.promotion;
        m.defect = member.defect;
        Ok(())
    }

    fn pending_memberships(&mut self, asset: &AssetId) -> StoreResult<Vec<BatchId>> {
        Ok(self
            .s
            .batch_members
            .values()
            .filter(|m| {
                &m.asset == asset
                    && !m.detached
                    && m.verdict == Some(BatchVerdict::Pending)
                    && self.s.batches[&m.batch].decided_at.is_none()
            })
            .map(|m| m.batch)
            .collect())
    }

    fn batch_task_members(
        &mut self,
        batch: BatchId,
        set: MemberSet,
    ) -> StoreResult<Vec<(AssetId, String)>> {
        Ok(self
            .s
            .batch_members
            .range((batch, AssetId::from_digest(&[0; 32]))..)
            .take_while(|((b, _), _)| *b == batch)
            .map(|(_, m)| m)
            .filter(|m| match set {
                MemberSet::Unpromoted => !m.sampled && m.promotion.is_none(),
                MemberSet::Promoted => m.promotion == Some(Promotion::Promoted),
            })
            .map(|m| {
                // 脱离的成员不取再导入的资源的标题（与 SQLite 相同）
                let title = self
                    .s
                    .assets
                    .get(&m.asset)
                    .filter(|_| !m.detached)
                    .map(|(a, _)| a.title.clone())
                    .unwrap_or_default();
                (m.asset.clone(), title)
            })
            .collect())
    }

    fn baseline_term_ids(&mut self, asset: &AssetId) -> StoreResult<Vec<TermId>> {
        let mut ids = self
            .s
            .baselines
            .get(asset)
            .map(|b| b.term_ids.clone())
            .unwrap_or_default();
        ids.sort();
        Ok(ids)
    }

    fn assets_with_terms(&mut self, terms: &[TermId]) -> StoreResult<Vec<(AssetId, String)>> {
        Ok(self
            .s
            .baselines
            .iter()
            .filter(|(_, b)| b.term_ids.iter().any(|t| terms.contains(t)))
            .map(|(id, _)| (id.clone(), self.s.assets[id].0.title.clone()))
            .collect())
    }

    fn proposal(&mut self, id: ProposalId) -> StoreResult<Option<Proposal>> {
        Ok(self.s.proposals.get(&id).cloned())
    }

    fn pending_proposals(&mut self, asset: &AssetId) -> StoreResult<Vec<Proposal>> {
        let mut out: Vec<Proposal> = self
            .s
            .proposals
            .values()
            .filter(|p| &p.asset_id == asset && p.status == ProposalStatus::Pending)
            .cloned()
            .collect();
        out.sort_by_key(|p| (p.created_at, p.id));
        Ok(out)
    }

    fn pending_proposal_count(&mut self, asset: &AssetId) -> StoreResult<u64> {
        Ok(self
            .s
            .proposals
            .values()
            .filter(|p| &p.asset_id == asset && p.status == ProposalStatus::Pending)
            .count() as u64)
    }

    fn latest_proposal(
        &mut self,
        asset: &AssetId,
        provider: &str,
        kind: ProposalKind,
    ) -> StoreResult<Option<Proposal>> {
        Ok(self
            .s
            .proposals
            .values()
            .filter(|p| &p.asset_id == asset && p.provider == provider && p.kind == kind)
            .max_by_key(|p| (p.created_at, p.id))
            .cloned())
    }

    fn insert_proposal(&mut self, proposal: &Proposal) -> StoreResult<()> {
        check_proposal(proposal)?;
        self.s.proposals.insert(proposal.id, proposal.clone());
        Ok(())
    }

    fn update_proposal(&mut self, proposal: &Proposal) -> StoreResult<()> {
        assert!(self.s.proposals.contains_key(&proposal.id));
        check_proposal(proposal)?;
        self.s.proposals.insert(proposal.id, proposal.clone());
        Ok(())
    }

    fn setting(&mut self, key: &str) -> StoreResult<Option<String>> {
        Ok(self.s.settings.get(key).cloned())
    }

    fn set_setting(&mut self, key: &str, value_json: &str) -> StoreResult<()> {
        self.s
            .settings
            .insert(key.to_string(), value_json.to_string());
        Ok(())
    }

    fn llm_providers(&mut self) -> StoreResult<Vec<crate::LlmProviderRecord>> {
        Ok(self.s.llm_providers.values().cloned().collect())
    }

    fn llm_provider(&mut self, name: &str) -> StoreResult<Option<crate::LlmProviderRecord>> {
        Ok(self.s.llm_providers.get(name).cloned())
    }

    fn put_llm_provider(&mut self, provider: &crate::LlmProviderRecord) -> StoreResult<()> {
        self.s
            .llm_providers
            .insert(provider.name.clone(), provider.clone());
        Ok(())
    }

    fn delete_llm_provider(&mut self, name: &str) -> StoreResult<bool> {
        Ok(self.s.llm_providers.remove(name).is_some())
    }

    fn region_providers(&mut self) -> StoreResult<Vec<crate::RegionProviderRecord>> {
        Ok(self.s.region_providers.values().cloned().collect())
    }

    fn region_provider(&mut self, name: &str) -> StoreResult<Option<crate::RegionProviderRecord>> {
        Ok(self.s.region_providers.get(name).cloned())
    }

    fn put_region_provider(&mut self, provider: &crate::RegionProviderRecord) -> StoreResult<()> {
        self.s
            .region_providers
            .insert(provider.name.clone(), provider.clone());
        Ok(())
    }

    fn delete_region_provider(&mut self, name: &str) -> StoreResult<bool> {
        Ok(self.s.region_providers.remove(name).is_some())
    }

    fn prompt_presets(
        &mut self,
        purpose: Option<descrit_domain::prompt::PromptPurpose>,
    ) -> StoreResult<Vec<descrit_domain::prompt::PromptPreset>> {
        use descrit_domain::prompt::PromptPurpose;
        let mut out: Vec<_> = self
            .s
            .prompt_presets
            .values()
            .filter(|p| purpose.is_none_or(|x| x == p.purpose))
            .cloned()
            .collect();
        out.sort_by(|a, b| {
            let rank = |p: PromptPurpose| PromptPurpose::ALL.iter().position(|x| *x == p);
            rank(a.purpose)
                .cmp(&rank(b.purpose))
                .then_with(|| a.name.cmp(&b.name))
        });
        Ok(out)
    }

    fn prompt_preset(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptPreset>> {
        Ok(self.s.prompt_presets.get(&id).cloned())
    }

    fn put_prompt_preset(
        &mut self,
        preset: &descrit_domain::prompt::PromptPreset,
    ) -> StoreResult<()> {
        // 与 SQLite 的 UNIQUE (purpose, name) 一致
        if self
            .s
            .prompt_presets
            .values()
            .any(|p| p.id != preset.id && p.purpose == preset.purpose && p.name == preset.name)
        {
            return Err(crate::StoreError(format!(
                "UNIQUE constraint failed: prompt_presets.name {}",
                preset.name
            )));
        }
        let created_at = self
            .s
            .prompt_presets
            .get(&preset.id)
            .map_or(preset.created_at, |p| p.created_at);
        self.s.prompt_presets.insert(
            preset.id,
            descrit_domain::prompt::PromptPreset {
                created_at,
                ..preset.clone()
            },
        );
        Ok(())
    }

    fn delete_prompt_preset(&mut self, id: descrit_domain::UserPresetId) -> StoreResult<bool> {
        self.s.prompt_versions.retain(|(p, _), _| *p != id);
        Ok(self.s.prompt_presets.remove(&id).is_some())
    }

    fn prompt_versions(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Vec<descrit_domain::prompt::PromptVersion>> {
        Ok(self
            .s
            .prompt_versions
            .range((id, 0)..=(id, u32::MAX))
            .rev()
            .map(|(_, v)| v.clone())
            .collect())
    }

    fn latest_prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptVersion>> {
        Ok(self.prompt_versions(id)?.into_iter().next())
    }

    fn prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
        version: u32,
    ) -> StoreResult<Option<descrit_domain::prompt::PromptVersion>> {
        Ok(self.s.prompt_versions.get(&(id, version)).cloned())
    }

    fn insert_prompt_version(
        &mut self,
        id: descrit_domain::UserPresetId,
        version: &descrit_domain::prompt::PromptVersion,
    ) -> StoreResult<()> {
        if !self.s.prompt_presets.contains_key(&id)
            || self.s.prompt_versions.contains_key(&(id, version.version))
            || version.created_at.is_none()
        {
            return Err(crate::StoreError(format!(
                "cannot insert version {} of prompt preset {id}",
                version.version
            )));
        }
        self.s
            .prompt_versions
            .insert((id, version.version), version.clone());
        Ok(())
    }

    fn put_annotation_call(&mut self, call: &crate::EncodedCall) -> StoreResult<()> {
        if !self.s.assets.contains_key(&call.summary.asset_id) {
            return Ok(());
        }
        let record: descrit_domain::CallRecord =
            serde_json::from_slice(&call.body).map_err(|e| crate::StoreError(e.to_string()))?;
        if record.summary() != call.summary {
            return Err(StoreError("the summary does not match the record".into()));
        }
        self.s
            .annotation_calls
            .insert((record.asset_id.clone(), record.step), record);
        Ok(())
    }

    fn annotation_call(
        &mut self,
        id: descrit_domain::CallId,
    ) -> StoreResult<Option<descrit_domain::CallRecord>> {
        Ok(self
            .s
            .annotation_calls
            .values()
            .find(|r| r.call_id == id)
            .cloned())
    }
}

impl MemTx {
    fn insert_members(&mut self, members: &[BatchMemberRecord]) -> StoreResult<()> {
        // (批次, 名次) 唯一：先取出这些批次已有的名次
        let batches: HashSet<BatchId> = members.iter().map(|m| m.batch).collect();
        let open = self.s.open_memberships();
        let mut ranks: HashSet<(BatchId, u64)> = self
            .s
            .batch_members
            .values()
            .filter(|m| batches.contains(&m.batch))
            .map(|m| (m.batch, m.sample_rank))
            .collect();
        for m in members {
            check_member(m)?;
            if m.detached {
                return Err(StoreError(
                    "a new review batch member cannot be detached".into(),
                ));
            }
            if !self.s.batches.contains_key(&m.batch) {
                return Err(StoreError(format!("FOREIGN KEY batch {}", m.batch)));
            }
            if self
                .s
                .batch_members
                .contains_key(&(m.batch, m.asset.clone()))
            {
                return Err(StoreError(format!(
                    "UNIQUE review_batch_members ({}, {})",
                    m.batch, m.asset
                )));
            }
            if !ranks.insert((m.batch, m.sample_rank)) {
                return Err(StoreError(format!(
                    "UNIQUE review_batch_members_rank ({}, {})",
                    m.batch, m.sample_rank
                )));
            }
            if !self.s.baselines.contains_key(&m.asset) {
                return Err(StoreError(format!(
                    "batch member {}: the asset has no baseline",
                    m.asset
                )));
            }
            // 与 SQLite 的 batch_members_one_open 触发器一致
            if self.s.batches[&m.batch].status == BatchStatus::Open
                && open.get(&m.asset).is_some_and(|o| *o != m.batch)
            {
                return Err(StoreError(
                    "the asset is already a member of another open review batch".into(),
                ));
            }
            self.s
                .batch_members
                .insert((m.batch, m.asset.clone()), m.clone());
        }
        Ok(())
    }
}

/// 与 SQLite 中 review_batch_members 的 CHECK 一致。
fn check_member(m: &BatchMemberRecord) -> StoreResult<()> {
    let ok = m.sampled == m.verdict.is_some()
        && (m.verdict_revision.is_none()
            || matches!(m.verdict, Some(BatchVerdict::Pass | BatchVerdict::Fixed)))
        && (!m.sampled || m.promotion.is_none());
    if ok {
        Ok(())
    } else {
        Err(StoreError(format!(
            "CHECK review_batch_members ({}, {})",
            m.batch, m.asset
        )))
    }
}

impl MemState {
    /// 批次的计数：与 SQLite 的触发器相同的定义（见 `BatchCounters`），按成员、基准与资源计算。
    fn batch_counters(&self, id: BatchId) -> BatchCounters {
        let mut c = BatchCounters::default();
        for m in self
            .batch_members
            .range((id, AssetId::from_digest(&[0; 32]))..)
            .take_while(|((b, _), _)| *b == id)
            .map(|(_, m)| m)
        {
            c.members += 1;
            c.sampled += u64::from(m.sampled);
            match m.verdict {
                Some(BatchVerdict::Pending) => {
                    c.pending += 1;
                    let active = !m.detached
                        && self
                            .assets
                            .get(&m.asset)
                            .is_some_and(|(_, st)| *st == AssetStatus::Active);
                    c.excluded += u64::from(!active);
                }
                Some(BatchVerdict::Pass) => c.pass += 1,
                Some(BatchVerdict::Fixed) => c.fixed += 1,
                None => {}
            }
            match m.promotion {
                Some(Promotion::Promoted) => c.promoted += 1,
                Some(Promotion::Revoked) => {
                    c.promoted += 1;
                    c.revoked += 1;
                }
                Some(Promotion::Skipped) => c.skipped += 1,
                None => {}
            }
            c.defects += u64::from(m.defect);
        }
        c.still_sampled = self
            .baselines
            .values()
            .filter(|b| b.review_batch == Some(id))
            .count() as u64;
        c
    }

    /// 资源作为成员所在的 open 批次（由没有脱离的成员行与批次状态得出，与 SQLite 的 `OPEN_BATCH_OF` 相同）。
    fn open_batch_of(&self, asset: &AssetId) -> Option<BatchId> {
        self.batch_members
            .values()
            .find(|m| {
                &m.asset == asset
                    && !m.detached
                    && self.batches[&m.batch].status == BatchStatus::Open
            })
            .map(|m| m.batch)
    }

    /// 全部资源所在的 open 批次。
    fn open_memberships(&self) -> HashMap<AssetId, BatchId> {
        self.batch_members
            .values()
            .filter(|m| !m.detached && self.batches[&m.batch].status == BatchStatus::Open)
            .map(|m| (m.asset.clone(), m.batch))
            .collect()
    }

    /// 批次的不变量（每次提交时检查，对应 SQLite 的 CHECK、外键与启动检查）：同一资源至多是一个 open 批次的
    /// 成员（脱离的行不算），没有脱离的成员行的资源存在，review_batch 只在 sampled 时、指向存在的批次，且不指向
    /// 脱离的成员行。
    fn check_batches(&self) {
        let mut open: HashMap<&AssetId, BatchId> = HashMap::new();
        for m in self.batch_members.values() {
            assert!(
                m.detached || self.assets.contains_key(&m.asset),
                "batch member ({}, {}) no longer exists but is not detached",
                m.batch,
                m.asset
            );
            if !m.detached
                && self.batches[&m.batch].status == BatchStatus::Open
                && let Some(other) = open.insert(&m.asset, m.batch)
            {
                panic!(
                    "{} is a member of two open batches ({other}, {})",
                    m.asset, m.batch
                );
            }
        }
        for (asset, b) in &self.baselines {
            if let Some(id) = b.review_batch {
                assert_eq!(
                    b.review_state,
                    ReviewState::Sampled,
                    "review_batch of {asset}"
                );
                assert!(self.batches.contains_key(&id), "review_batch of {asset}");
                assert!(
                    !self
                        .batch_members
                        .get(&(id, asset.clone()))
                        .is_some_and(|m| m.detached),
                    "review_batch of {asset} points at a detached member row"
                );
            }
        }
    }
}

/// 与 SQLite 中 proposals 的 CHECK 相同（`(status = 'pending') = (open_entries > 0)`，`open_entries` 存
/// `Proposal::pending_entries()`）：违反时与 SQLite 一样返回存储错误，而不是悄悄接受。
fn check_proposal(proposal: &Proposal) -> StoreResult<()> {
    if proposal.is_consistent() {
        Ok(())
    } else {
        Err(StoreError(format!(
            "CHECK constraint failed: proposal {} is {} with {} pending entries",
            proposal.id,
            proposal.status.as_str(),
            proposal.pending_entries()
        )))
    }
}

impl MemTx {
    fn set_status_where(&mut self, job: JobId, from: ItemStatus, to: ItemStatus) -> u64 {
        let mut n = 0;
        for item in self.s.items.entry(job).or_default() {
            if item.status == from {
                item.status = to;
                item.error = None;
                n += 1;
            }
        }
        n
    }
}

/// 用 std 的哈希拼出 64 位十六进制，代替 SHA-256（测试中不需要密码学强度）。
fn fake_digest(bytes: &[u8]) -> AssetId {
    let mut out = String::new();
    for seed in 0u64..4 {
        let mut h = std::collections::hash_map::DefaultHasher::new();
        seed.hash(&mut h);
        bytes.hash(&mut h);
        out.push_str(&format!("{:016x}", h.finish()));
    }
    AssetId::parse(&out).unwrap()
}

struct MemCas(Shared, AtomicU64);

impl Cas for MemCas {
    fn stage(&self, reader: &mut dyn Read) -> io::Result<StagedBlob> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        let temp_path = PathBuf::from(format!(
            "/tmp/stage-{}",
            self.1.fetch_add(1, Ordering::Relaxed)
        ));
        let staged = StagedBlob {
            asset_id: fake_digest(&bytes),
            byte_size: bytes.len() as u64,
            temp_path,
        };
        self.0
            .lock()
            .unwrap()
            .cas_tmp
            .insert(staged.temp_path.clone(), bytes);
        Ok(staged)
    }

    fn commit(&self, staged: StagedBlob) -> io::Result<()> {
        let mut s = self.0.lock().unwrap();
        let bytes = s.cas_tmp.remove(&staged.temp_path).expect("staged");
        s.cas.entry(staged.asset_id).or_insert(bytes);
        Ok(())
    }

    fn discard(&self, staged: StagedBlob) {
        self.0.lock().unwrap().cas_tmp.remove(&staged.temp_path);
    }

    fn path(&self, id: &AssetId) -> PathBuf {
        PathBuf::from(format!("/cas/{id}"))
    }

    fn open(&self, id: &AssetId) -> io::Result<(Box<dyn Read + Send>, u64)> {
        let bytes =
            self.0.lock().unwrap().cas.get(id).cloned().ok_or_else(|| {
                io::Error::new(io::ErrorKind::NotFound, format!("no CAS file {id}"))
            })?;
        let len = bytes.len() as u64;
        Ok((Box::new(io::Cursor::new(bytes)), len))
    }

    fn remove(&self, id: &AssetId) -> io::Result<()> {
        self.0.lock().unwrap().cas.remove(id);
        Ok(())
    }
}

/// 内容中含有 `BAD` 时视为无法解码，以 `PANIC` 结尾时 panic；宽度取字节数，高度固定为 20。
struct MemThumbs(Shared);

impl MemThumbs {
    fn read(&self, src: &Path) -> Result<Vec<u8>, MediaError> {
        let id = AssetId::parse(src.file_name().unwrap().to_str().unwrap()).unwrap();
        let bytes = self
            .0
            .lock()
            .unwrap()
            .cas
            .get(&id)
            .cloned()
            .ok_or_else(|| MediaError::unreadable("missing"))?;
        if bytes.windows(3).any(|w| w == b"BAD") {
            return Err(MediaError::unreadable("corrupt"));
        }
        // 用于测试执行器 panic 的处理（此时没有持有任何锁）
        assert!(!bytes.ends_with(b"PANIC"), "injected panic");
        Ok(bytes)
    }
}

impl Thumbnailer for MemThumbs {
    fn probe(&self, src: &Path, _media: MediaType) -> Result<ImageInfo, MediaError> {
        let bytes = self.read(src)?;
        Ok(ImageInfo {
            width: bytes.len() as u32,
            height: 20,
        })
    }

    fn ensure(&self, id: &AssetId, src: &Path, size: u32) -> Result<PathBuf, MediaError> {
        self.read(src)?;
        self.0.lock().unwrap().thumbs.insert((id.clone(), size));
        Ok(PathBuf::from(format!("/thumbs/{id}_{size}.jpg")))
    }

    fn remove_all(&self, id: &AssetId) -> io::Result<()> {
        self.0.lock().unwrap().thumbs.retain(|(a, _)| a != id);
        Ok(())
    }
}

struct MemFiles(Shared);

impl MemState {
    /// 按 `links` 解析符号链接（只解析一层）。
    fn resolve(&self, path: &Path) -> PathBuf {
        for (from, to) in &self.links {
            if let Ok(rest) = path.strip_prefix(from) {
                return if rest.as_os_str().is_empty() {
                    to.clone()
                } else {
                    to.join(rest)
                };
            }
        }
        path.to_path_buf()
    }
}

impl LocalFiles for MemFiles {
    /// 内存文件系统使用 POSIX 形式的路径（`/roots/a`）；在 Windows 上它们没有盘符，
    /// `Path::is_absolute` 为 false，所以这里以「有根」作为绝对路径。
    fn is_absolute(&self, path: &Path) -> bool {
        path.has_root()
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        let s = self.0.lock().unwrap();
        let real = s.resolve(path);
        if s.files.keys().any(|f| f.starts_with(&real)) {
            Ok(real)
        } else {
            Err(io::Error::from(io::ErrorKind::NotFound))
        }
    }

    fn list_files(&self, path: &Path, recursive: bool) -> io::Result<Vec<PathBuf>> {
        let s = self.0.lock().unwrap();
        let files: Vec<PathBuf> = s
            .files
            .keys()
            .filter(|f| {
                f.starts_with(path)
                    && (recursive || f.parent() == Some(path) || f.as_path() == path)
            })
            .cloned()
            .collect();
        if files.is_empty() {
            return Err(io::Error::from(io::ErrorKind::NotFound));
        }
        Ok(files)
    }

    fn open(&self, path: &Path) -> io::Result<OpenedFile> {
        let s = self.0.lock().unwrap();
        let real_path = s.resolve(path);
        let bytes = s
            .files
            .get(&real_path)
            .cloned()
            .ok_or(io::ErrorKind::NotFound)?;
        Ok(OpenedFile {
            reader: Box::new(io::Cursor::new(bytes)),
            real_path,
        })
    }
}

struct MemStaging(Shared);

impl UploadStaging for MemStaging {
    fn write(&self, session: UploadSessionId, key: &str, reader: &mut dyn Read) -> io::Result<u64> {
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        let n = bytes.len() as u64;
        self.0
            .lock()
            .unwrap()
            .staged
            .insert((session, key.to_string()), bytes);
        Ok(n)
    }

    fn open(&self, session: UploadSessionId, key: &str) -> io::Result<Box<dyn Read + Send>> {
        let bytes = self
            .0
            .lock()
            .unwrap()
            .staged
            .get(&(session, key.to_string()))
            .cloned();
        Ok(Box::new(io::Cursor::new(
            bytes.ok_or(io::ErrorKind::NotFound)?,
        )))
    }

    fn remove(&self, session: UploadSessionId, key: &str) -> io::Result<()> {
        self.0
            .lock()
            .unwrap()
            .staged
            .remove(&(session, key.to_string()));
        Ok(())
    }

    fn sessions(&self) -> io::Result<Vec<UploadSessionId>> {
        let s = self.0.lock().unwrap();
        let ids: BTreeSet<UploadSessionId> = s.staged.keys().map(|(id, _)| *id).collect();
        Ok(ids.into_iter().collect())
    }

    fn keys(&self, session: UploadSessionId) -> io::Result<Vec<String>> {
        let s = self.0.lock().unwrap();
        Ok(s.staged
            .keys()
            .filter(|(id, _)| *id == session)
            .map(|(_, k)| k.clone())
            .collect())
    }

    fn remove_session(&self, session: UploadSessionId) -> io::Result<()> {
        self.0
            .lock()
            .unwrap()
            .staged
            .retain(|(s, _), _| *s != session);
        Ok(())
    }
}

/// 每次读取前进 1 毫秒，保证时间戳不重复。
struct TestClock(AtomicI64);

impl Clock for TestClock {
    fn now(&self) -> Timestamp {
        Timestamp::from_unix_millis(self.0.fetch_add(1, Ordering::Relaxed))
    }
}

struct SeqIds(AtomicU64);

impl IdGen for SeqIds {
    fn ulid(&self) -> ulid::Ulid {
        ulid::Ulid::from_parts(
            1_795_581_060_000,
            u128::from(self.0.fetch_add(1, Ordering::Relaxed)),
        )
    }
}

#[derive(Default)]
struct RecEvents(Mutex<Vec<Event>>);

impl EventSink for RecEvents {
    fn publish(&self, event: Event) {
        self.0.lock().unwrap().push(event);
    }
}

#[derive(Default)]
struct CountWaker(AtomicUsize);

impl JobWaker for CountWaker {
    fn wake(&self) {
        self.0.fetch_add(1, Ordering::Relaxed);
    }
}

/// 内存 CAS 的解码器：内容中含有 `BAD` 时无法解码，含有 `HUGE` 时超过上限；
/// 宽度取字节数，高度固定为 20（与 `MemThumbs::probe` 一致）。
struct MemDecoder(Shared);

impl ImageDecoder for MemDecoder {
    fn decode(&self, src: &Path, _media: MediaType) -> Result<RgbaImage, MediaError> {
        let id = AssetId::parse(src.file_name().unwrap().to_str().unwrap()).unwrap();
        let bytes = self
            .0
            .lock()
            .unwrap()
            .cas
            .get(&id)
            .cloned()
            .ok_or_else(|| MediaError::unreadable("missing"))?;
        if bytes.windows(3).any(|w| w == b"BAD") {
            return Err(MediaError::unreadable("corrupt"));
        }
        if bytes.windows(4).any(|w| w == b"HUGE") {
            return Err(MediaError::too_large("huge"));
        }
        let width = bytes.len() as u32;
        Ok(RgbaImage {
            width,
            height: 20,
            pixels: vec![0; (width * 20 * 4) as usize],
        })
    }

    /// 尺寸按长边等比缩小（像素全为 0）。
    fn decode_scaled(
        &self,
        src: &Path,
        media: MediaType,
        max_edge: u32,
    ) -> Result<RgbaImage, MediaError> {
        let full = self.decode(src, media)?;
        let (width, height) =
            descrit_domain::thumbnail_size(full.width, full.height, max_edge.max(1));
        Ok(RgbaImage {
            width,
            height,
            pixels: vec![0; (width * height * 4) as usize],
        })
    }
}

/// 假模型：固定分数表，按图像宽度（内存解码器中为内容字节数）可以覆盖输出。
#[derive(Clone)]
pub struct FakeModel {
    pub info: ModelInfo,
    pub table: TagTable,
    pub scores: Vec<f32>,
    pub rating: RatingScores,
    pub overrides: HashMap<u32, (Vec<f32>, RatingScores)>,
}

/// 构造假模型：`tags` 为 (名称, 类别, 默认分数)。
pub fn fake_model(id: &str, tags: &[(&str, TagCategory, f32)], rating: RatingScores) -> FakeModel {
    let table = TagTable {
        sha256: format!("{:0>64}", id.len()),
        verbatim_list: Some(descrit_domain::VERBATIM_WD14_KAOMOJI.into()),
        tags: tags
            .iter()
            .enumerate()
            .map(|(i, (name, category, _))| TableTag {
                name: name.to_string(),
                category: *category,
                verbatim: descrit_domain::WD14_KAOMOJI.contains(name),
                count: Some(1000 - i as u64),
            })
            .collect(),
    };
    FakeModel {
        info: ModelInfo {
            model_id: id.to_string(),
            name: id.to_string(),
            path: format!("/models/{id}"),
            manifest: ManifestSource::Inferred,
            problem: None,
            sha256: None,
            input_size: None,
            tag_count: Some(tags.len() as u64),
            thresholds: Thresholds {
                general: 0.35,
                character: 0.85,
            },
            tags_sha256: Some(table.sha256.clone()),
            loaded: false,
            license: None,
            source_url: None,
        },
        table,
        scores: tags.iter().map(|(_, _, s)| *s).collect(),
        rating,
        overrides: HashMap::new(),
    }
}

#[derive(Clone)]
pub struct FakeModelsState {
    pub runtime: RuntimeStatus,
    pub models: BTreeMap<String, FakeModel>,
    pub loaded: BTreeSet<String>,
    /// 会话加载次数
    pub loads: usize,
    /// `session()` 失败（模拟执行时才变为不可用）
    pub fail_session: Option<ModelProblem>,
    /// `tag_table()` 失败
    pub fail_tag_table: bool,
    /// `infer()` 返回推理错误
    pub fail_infer: bool,
    /// 内置清单（默认：运行库 `onnxruntime-cpu` 已安装、模型 `wd-fake-tagger` 未安装）
    pub catalog: Vec<CatalogEntry>,
    /// 下一次 `fetch()` 的结果
    pub fetch_outcome: FakeFetch,
    /// `fetch()` 的调用：(任务, 来源的尝试顺序)
    pub fetch_calls: Vec<(JobId, Vec<String>)>,
    /// 有下载部分（staging）的任务
    pub staged: BTreeSet<JobId>,
    /// 获取改变了安装位置、下一次 `rescan()` 才反映到清单中的状态（与真实端口一样：清单状态是扫描的结果）
    pub pending_catalog: Vec<(String, CatalogState)>,
}

/// 假的获取结果。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FakeFetch {
    /// 逐个文件报告进度后安装成功（清单项变为 installed）
    Succeed,
    /// 下载一半后所有来源都失败（`checksum` 时为内容与哈希不符）
    Fail { checksum: bool },
    /// 下载完成，但安装位置已被占用（清单项变为 present）
    Occupied,
    /// 下载一半后一直等到取消标记被设置；10 秒内没有被中止时以来源错误（network_error）结束
    Block,
    /// 下载一半后报告被中止，但取消标记没有被设置（端口的错误）
    SpuriousInterrupt,
}

/// 假的清单项。
pub fn fake_catalog_entry(
    item_id: &str,
    kind: CatalogKind,
    state: CatalogState,
    files: &[(&str, u64)],
) -> CatalogEntry {
    CatalogEntry {
        item_id: item_id.to_string(),
        kind,
        name: item_id.to_uppercase(),
        version: "0123456789abcdef0123456789abcdef01234567".into(),
        size: files.iter().map(|(_, n)| n).sum(),
        license: Some("apache-2.0".into()),
        homepage: Some(format!("https://example.invalid/{item_id}")),
        sources: vec![
            "https://primary.example.invalid".into(),
            "https://mirror.example.invalid".into(),
        ],
        destination: match kind {
            CatalogKind::Runtime => format!("/data/runtime/managed/{item_id}/libonnxruntime.so"),
            CatalogKind::Model => format!("/models/{item_id}"),
        },
        recommended: kind == CatalogKind::Runtime,
        state,
        files: files
            .iter()
            .map(|(name, size)| CatalogFile {
                name: name.to_string(),
                size: *size,
            })
            .collect(),
    }
}

/// 默认的假清单中未安装的模型。
pub const FAKE_CATALOG_MODEL: &str = "wd-fake-tagger";

/// 假的模型注册表（不需要 ONNX Runtime）。
pub struct FakeModels {
    state: Mutex<FakeModelsState>,
    /// `rescan()` 开始时（反映安装之前）调用，测试用它观察扫描与任务状态的先后
    rescan_probe: Mutex<Option<RescanProbe>>,
    infers: Arc<AtomicUsize>,
    fail_infer: Arc<std::sync::atomic::AtomicBool>,
}

type RescanProbe = Box<dyn Fn() + Send>;

/// 默认的测试模型 `wd-test`：general 0.35 / character 0.85。
pub const TEST_MODEL: &str = "wd-test";

impl Default for FakeModels {
    fn default() -> Self {
        let model = fake_model(
            TEST_MODEL,
            &[
                ("1girl", TagCategory::General, 0.98),
                ("solo", TagCategory::General, 0.9),
                ("long_hair", TagCategory::General, 0.7),
                ("smile", TagCategory::General, 0.2),
                ("alice", TagCategory::Character, 0.9),
                ("bob", TagCategory::Character, 0.5),
                ("^_^", TagCategory::General, 0.1),
            ],
            RatingScores {
                general: 0.8,
                sensitive: 0.15,
                questionable: 0.04,
                explicit: 0.01,
            },
        );
        Self::with_models(vec![model])
    }
}

impl FakeModels {
    pub fn with_models(models: Vec<FakeModel>) -> Self {
        Self {
            state: Mutex::new(FakeModelsState {
                runtime: RuntimeStatus {
                    problem: None,
                    version: Some("1.99.0".into()),
                    library_path: Some("/fake/libonnxruntime.so".into()),
                    origin: Some(RuntimeOrigin::Configured),
                    verified: false,
                    execution_providers: vec![ExecutionProvider::Cpu],
                    active: Some(ExecutionProvider::Cpu),
                },
                models: models
                    .into_iter()
                    .map(|m| (m.info.model_id.clone(), m))
                    .collect(),
                loaded: BTreeSet::new(),
                loads: 0,
                fail_session: None,
                fail_tag_table: false,
                fail_infer: false,
                catalog: vec![
                    fake_catalog_entry(
                        "onnxruntime-cpu",
                        CatalogKind::Runtime,
                        CatalogState::Installed,
                        &[("microsoft.ml.onnxruntime.1.32.0.nupkg", 4096)],
                    ),
                    fake_catalog_entry(
                        FAKE_CATALOG_MODEL,
                        CatalogKind::Model,
                        CatalogState::NotInstalled,
                        &[("model.onnx", 3000), ("selected_tags.csv", 1000)],
                    ),
                ],
                fetch_outcome: FakeFetch::Succeed,
                fetch_calls: Vec::new(),
                staged: BTreeSet::new(),
                pending_catalog: Vec::new(),
            }),
            rescan_probe: Mutex::new(None),
            infers: Arc::new(AtomicUsize::new(0)),
            fail_infer: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
    }

    /// 每次 `rescan()` 开始时（反映安装之前）调用 `f`。
    pub fn on_rescan(&self, f: impl Fn() + Send + 'static) {
        *self.rescan_probe.lock().unwrap() = Some(Box::new(f));
    }

    pub fn update(&self, f: impl FnOnce(&mut FakeModelsState)) {
        let mut s = self.state.lock().unwrap();
        f(&mut s);
        self.fail_infer.store(s.fail_infer, Ordering::SeqCst);
    }

    pub fn snapshot(&self) -> FakeModelsState {
        self.state.lock().unwrap().clone()
    }

    pub fn infers(&self) -> usize {
        self.infers.load(Ordering::SeqCst)
    }
}

impl Models for FakeModels {
    fn registry(&self) -> ModelRegistry {
        let s = self.state.lock().unwrap();
        ModelRegistry {
            models_dir: "/models".into(),
            runtime: s.runtime.clone(),
            models: s
                .models
                .values()
                .map(|m| ModelInfo {
                    loaded: s.loaded.contains(&m.info.model_id),
                    ..m.info.clone()
                })
                .collect(),
            catalog: s.catalog.clone(),
        }
    }

    fn rescan(&self) -> ModelRegistry {
        if let Some(probe) = &*self.rescan_probe.lock().unwrap() {
            probe();
        }
        {
            let mut s = self.state.lock().unwrap();
            for (item, state) in std::mem::take(&mut s.pending_catalog) {
                if let Some(c) = s.catalog.iter_mut().find(|c| c.item_id == item) {
                    c.state = state;
                }
            }
        }
        self.registry()
    }

    fn tag_table(&self, model_id: &str) -> Result<TagTable, ModelError> {
        let s = self.state.lock().unwrap();
        if s.fail_tag_table {
            return Err(ModelError::Unavailable {
                problem: ModelProblem::TagsInvalid,
                message: "tag table unreadable".into(),
            });
        }
        s.models
            .get(model_id)
            .map(|m| m.table.clone())
            .ok_or_else(|| ModelError::NotFound(model_id.into()))
    }

    fn session(&self, model_id: &str) -> Result<LoadedSession, ModelError> {
        let mut s = self.state.lock().unwrap();
        if let Some(problem) = s.fail_session.or(s.runtime.problem) {
            return Err(ModelError::Unavailable {
                problem,
                message: "unavailable".into(),
            });
        }
        let m = s
            .models
            .get(model_id)
            .cloned()
            .ok_or_else(|| ModelError::NotFound(model_id.into()))?;
        let load_ms = if s.loaded.insert(model_id.to_string()) {
            s.loads += 1;
            Some(12.5)
        } else {
            None
        };
        Ok(LoadedSession {
            session: Arc::new(FakeSession {
                version: format!("{model_id}@0123456789ab"),
                model: m,
                infers: self.infers.clone(),
                fail: self.fail_infer.clone(),
            }),
            load_ms,
        })
    }

    fn unload_idle(&self) -> Vec<String> {
        let mut s = self.state.lock().unwrap();
        std::mem::take(&mut s.loaded).into_iter().collect()
    }

    fn fetch(
        &self,
        request: &FetchRequest<'_>,
        observer: &mut dyn FetchObserver,
        cancel: &std::sync::atomic::AtomicBool,
    ) -> Result<FetchDone, FetchError> {
        let (entry, outcome) = {
            let mut s = self.state.lock().unwrap();
            s.fetch_calls
                .push((request.job_id, request.sources.to_vec()));
            s.staged.insert(request.job_id);
            let entry = s
                .catalog
                .iter()
                .find(|c| c.item_id == request.item_id)
                .cloned()
                .ok_or_else(|| FetchError::UnknownItem(request.item_id.to_string()))?;
            (entry, s.fetch_outcome.clone())
        };
        let source = request.sources.first().cloned().unwrap_or_default();
        let first = &entry.files[0];
        observer.source(&first.name, &source);
        observer.progress(first.size / 2, first.size / 2);
        match outcome {
            FakeFetch::Fail { checksum } => {
                return Err(FetchError::Sources {
                    checksum,
                    message: format!("{}: all sources failed", first.name),
                });
            }
            FakeFetch::Block => {
                // 等到被中止；测试没有中止它时（测试本身有错）10 秒后以来源错误结束，任务失败而不是一直 running
                let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
                while !cancel.load(Ordering::SeqCst) {
                    if std::time::Instant::now() >= deadline {
                        return Err(FetchError::Sources {
                            checksum: false,
                            message: format!("{}: blocked fetch was never aborted", first.name),
                        });
                    }
                    std::thread::sleep(std::time::Duration::from_millis(5));
                }
                return Err(FetchError::Interrupted);
            }
            FakeFetch::SpuriousInterrupt => return Err(FetchError::Interrupted),
            FakeFetch::Succeed | FakeFetch::Occupied => {}
        }
        let mut local = 0;
        for f in &entry.files {
            observer.source(&f.name, &source);
            local += f.size;
            observer.progress(local, f.size);
            observer.file_done(&f.name);
        }
        let mut s = self.state.lock().unwrap();
        s.staged.remove(&request.job_id);
        let state = if outcome == FakeFetch::Occupied {
            CatalogState::Present
        } else {
            CatalogState::Installed
        };
        s.pending_catalog.push((request.item_id.to_string(), state));
        if outcome == FakeFetch::Occupied {
            return Err(FetchError::Occupied(format!(
                "{} is already occupied",
                entry.destination
            )));
        }
        Ok(FetchDone {
            path: entry.destination,
        })
    }

    fn discard_fetch(&self, job_id: JobId) {
        self.state.lock().unwrap().staged.remove(&job_id);
    }

    fn sweep_fetch_staging(&self, keep: &[JobId]) -> usize {
        let mut s = self.state.lock().unwrap();
        let before = s.staged.len();
        s.staged.retain(|j| keep.contains(j));
        before - s.staged.len()
    }
}

struct FakeSession {
    version: String,
    model: FakeModel,
    infers: Arc<AtomicUsize>,
    fail: Arc<std::sync::atomic::AtomicBool>,
}

impl TaggerSession for FakeSession {
    fn version(&self) -> &str {
        &self.version
    }

    fn execution_provider(&self) -> ExecutionProvider {
        ExecutionProvider::Cpu
    }

    fn tags(&self) -> &TagTable {
        &self.model.table
    }

    fn prepare(&self, image: &RgbaImage) -> Result<PreparedInput, ModelError> {
        Ok(PreparedInput {
            shape: vec![1],
            data: vec![image.width as f32],
        })
    }

    fn infer(&self, input: &PreparedInput) -> Result<TaggerOutput, ModelError> {
        if self.fail.load(Ordering::SeqCst) {
            return Err(ModelError::Inference("injected".into()));
        }
        self.infers.fetch_add(1, Ordering::SeqCst);
        let width = input.data.first().copied().unwrap_or(0.0) as u32;
        let (scores, rating) = self
            .model
            .overrides
            .get(&width)
            .cloned()
            .unwrap_or((self.model.scores.clone(), self.model.rating));
        Ok(TaggerOutput { scores, rating })
    }
}

pub struct Harness {
    pub app: Arc<App>,
    pub models: Arc<FakeModels>,
    /// 远程 LLM、区域提供方与凭据
    pub remote: crate::testing_remote::RemotePorts,
    /// 导出写出的文件（路径 → 内容）
    pub exports: crate::testing_datasets::MemExports,
    shared: Shared,
    clock: Arc<TestClock>,
    events: Arc<RecEvents>,
    waker: Arc<CountWaker>,
}

impl Default for Harness {
    fn default() -> Self {
        Self::new()
    }
}

impl Harness {
    pub fn new() -> Self {
        Self::with_models(FakeModels::default())
    }

    pub fn with_models(models: FakeModels) -> Self {
        let models = Arc::new(models);
        let shared: Shared = Arc::default();
        let clock = Arc::new(TestClock(AtomicI64::new(1_795_581_060_000)));
        let events = Arc::new(RecEvents::default());
        let waker = Arc::new(CountWaker::default());
        let exports = crate::testing_datasets::MemExports::default();
        let remote = crate::testing_remote::RemotePorts::default();
        let ports = Ports {
            store: Arc::new(MemStore(shared.clone())),
            cas: Arc::new(MemCas(shared.clone(), AtomicU64::new(0))),
            thumbs: Arc::new(MemThumbs(shared.clone())),
            decoder: Arc::new(MemDecoder(shared.clone())),
            models: models.clone(),
            files: Arc::new(MemFiles(shared.clone())),
            staging: Arc::new(MemStaging(shared.clone())),
            clock: clock.clone(),
            ids: Arc::new(SeqIds(AtomicU64::new(1))),
            events: events.clone(),
            waker: waker.clone(),
            exports: Arc::new(exports.clone()),
            llm: remote.llm.clone(),
            region: remote.region.clone(),
            secrets: remote.secrets.clone(),
            endpoints: Arc::new(crate::testing_remote::SimpleEndpoints),
        };
        let roots = vec![ImportRoot {
            path: PathBuf::from("/roots"),
            label: "roots".into(),
        }];
        let export_roots = vec![crate::ExportRoot {
            path: PathBuf::from("/exports"),
            label: "exports".into(),
        }];
        let h = Self {
            app: Arc::new(App::new(ports, roots, export_roots)),
            exports,
            models,
            remote,
            shared,
            clock,
            events,
            waker,
        };
        // 与服务启动时相同：扫描到的模型标签表登记为参考词库
        h.app.register_model_references().unwrap();
        h.clear_events();
        h
    }

    pub fn clear_events(&self) {
        self.events.0.lock().unwrap().clear();
    }

    /// 修改内存数据库（测试准备数据用）。
    pub fn edit(&self, f: impl FnOnce(&mut MemState)) {
        f(&mut self.shared.lock().unwrap());
    }

    /// 当前基准中含有该词条的资源数（含回收站）。
    pub fn usage(&self, term: TermId) -> usize {
        self.state()
            .baselines
            .values()
            .filter(|b| b.term_ids.contains(&term))
            .count()
    }

    pub fn term_id(&self, name: &str) -> Option<TermId> {
        self.state()
            .terms
            .values()
            .find(|t| t.name == name)
            .map(|t| t.id)
    }

    pub fn state(&self) -> MemState {
        self.shared.lock().unwrap().clone()
    }

    pub fn events(&self) -> Vec<Event> {
        self.events.0.lock().unwrap().clone()
    }

    pub fn wakes(&self) -> usize {
        self.waker.0.load(Ordering::Relaxed)
    }

    pub fn advance(&self, ms: i64) {
        self.clock.0.fetch_add(ms, Ordering::Relaxed);
    }

    pub fn add_file(&self, path: &str, bytes: Vec<u8>) {
        self.shared
            .lock()
            .unwrap()
            .files
            .insert(PathBuf::from(path), bytes);
    }

    /// 直接写入暂存区（不经过上传会话）。
    pub fn stage_raw(&self, session: UploadSessionId, key: &str, bytes: &[u8]) {
        self.shared
            .lock()
            .unwrap()
            .staged
            .insert((session, key.to_string()), bytes.to_vec());
    }

    /// 把 `from`（文件或目录）变成指向 `to` 的符号链接。
    pub fn link(&self, from: &str, to: &str) {
        self.shared
            .lock()
            .unwrap()
            .links
            .insert(PathBuf::from(from), PathBuf::from(to));
    }

    pub fn remove_file(&self, path: &str) {
        self.shared.lock().unwrap().files.remove(Path::new(path));
    }

    /// 直接写入一个 active 资源。
    pub fn seed_asset(&self, n: u8) -> AssetId {
        let bytes = png_bytes(n);
        let id = fake_digest(&bytes);
        let asset = Asset {
            id: id.clone(),
            media: MediaType::Png,
            byte_size: bytes.len() as u64,
            width: 10,
            height: 20,
            origin: AssetOrigin::Imported,
            title: format!("asset-{n}"),
            imported_at: Timestamp::from_unix_millis(0),
        };
        let body = crate::empty_document_json(ReferenceSize {
            width: asset.width,
            height: asset.height,
        });
        let hash = crate::sha256_hex(body.as_bytes());
        let mut s = self.shared.lock().unwrap();
        s.assets.insert(id.clone(), (asset, AssetStatus::Active));
        s.cas.insert(id.clone(), bytes);
        s.blobs.insert(hash.clone(), body);
        s.baselines.insert(
            id.clone(),
            MemBaseline {
                revision: 0,
                review_state: ReviewState::Empty,
                protected: false,
                content_hash: hash,
                updated_at: None,
                term_ids: Vec::new(),
                item_terms: Vec::new(),
                open_issues: 0,
                review_batch: None,
            },
        );
        id
    }

    /// 依次执行全部可执行的任务，直到没有任务。
    pub fn run_all(&self) {
        while let Some(id) = self
            .app
            .claim_next_job(&[
                ResourceClass::Cpu,
                ResourceClass::Gpu,
                ResourceClass::Net,
                ResourceClass::Llm,
            ])
            .unwrap()
        {
            // 与调度器一致：执行中出现错误时任务整体失败
            loop {
                match self.app.run_job_step(id) {
                    Ok(Step::Continue(_)) => {}
                    Ok(Step::Finished(_)) => break,
                    Err(e) => {
                        self.app.fail_job(id, &e).unwrap();
                        break;
                    }
                }
            }
        }
    }
}

/// 以 PNG 文件头开头的测试内容（内存实现不解码）。
pub fn png_bytes(n: u8) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(&[n; 8]);
    v
}

/// 空的内存存储（端口一致性测试用）。
pub fn mem_store() -> Arc<dyn Store> {
    Arc::new(MemStore(Arc::default()))
}

/// 参考词库与等价成员的端口一致性：同一组操作在内存实现与 SQLite 上的结果（包括违反约束时的错误）相同。
/// descrit-store 的测试用 SQLite 调用它，本 crate 的测试用内存实现调用它。
pub fn reference_port_conformance(store: &dyn Store) {
    use descrit_domain::{CategoryMap, CategoryPreset, ReferenceFormat, VocabularyOrigin};
    let t = Timestamp::from_unix_millis(1_795_581_060_000);
    let vocab =
        |n: u128, name: &str, origin: VocabularyOrigin, priority: u32| ReferenceVocabularyRecord {
            id: VocabularyId(ulid::Ulid(n)),
            name: name.into(),
            origin,
            enabled: true,
            priority,
            category_map: CategoryMap::from_preset(CategoryPreset::Booru, ["0", "4"]),
            tags_sha256: None,
            verbatim_list: None,
            note: None,
            term_count: 0,
            source_counts: BTreeMap::new(),
            created_at: t,
            updated_at: t,
        };
    let input = |name: &str, src: &str, count: Option<u64>| ReferenceTermInput {
        name: name.into(),
        source_category: src.into(),
        count,
    };
    let model = |id: &str| VocabularyOrigin::Model {
        model_id: id.into(),
    };
    let file = VocabularyOrigin::File {
        file_name: Some("tags.csv".into()),
        format: ReferenceFormat::Csv,
    };
    let a = vocab(1, "wd", model("m"), 0);
    let b = vocab(2, "csv", file.clone(), 1);
    let mut tx = store.begin().unwrap();
    tx.insert_reference_vocabulary(&a).unwrap();
    tx.insert_reference_vocabulary(&b).unwrap();
    assert!(
        tx.insert_reference_vocabulary(&vocab(3, "wd", file.clone(), 2))
            .is_err(),
        "名称唯一"
    );
    assert!(
        tx.insert_reference_vocabulary(&vocab(3, "wd2", model("m"), 2))
            .is_err(),
        "每个模型一个"
    );
    assert!(
        tx.insert_reference_vocabulary(&vocab(1, "other", file, 2))
            .is_err(),
        "ID 唯一"
    );
    let mut renamed = b.clone();
    renamed.name = "wd".into();
    assert!(
        tx.update_reference_vocabulary(&renamed).is_err(),
        "改名后重名"
    );
    renamed.name = "csv2".into();
    renamed.priority = 5;
    tx.update_reference_vocabulary(&renamed).unwrap();
    let listed = tx.reference_vocabularies().unwrap();
    assert_eq!(
        listed
            .iter()
            .map(|v| (v.name.as_str(), v.priority))
            .collect::<Vec<_>>(),
        [("wd", 0), ("csv2", 5)],
        "按 priority 升序"
    );
    assert_eq!(tx.reference_vocabulary(a.id).unwrap().unwrap(), a);

    // 次数按 64 位有符号整数存储：超出时存储错误、不写入任何行
    assert!(
        tx.insert_reference_terms(
            a.id,
            &[
                input("ok", "0", Some(1)),
                input("big", "0", Some(i64::MAX as u64 + 1))
            ]
        )
        .is_err(),
        "次数超出 i64"
    );
    assert!(tx.reference_terms_of(a.id).unwrap().is_empty());
    tx.insert_reference_terms(a.id, &[input("x", "0", Some(5)), input("y", "4", None)])
        .unwrap();
    tx.insert_reference_terms(b.id, &[input("x", "1", None)])
        .unwrap();
    assert!(
        tx.insert_reference_terms(a.id, &[input("x", "0", None)])
            .is_err(),
        "(词库, 名称) 唯一"
    );
    let of_a = tx.reference_terms_of(a.id).unwrap();
    assert_eq!(
        of_a.iter()
            .map(|r| (r.name.as_str(), r.source_category.as_str(), r.count))
            .collect::<Vec<_>>(),
        [("x", "0", Some(5)), ("y", "4", None)]
    );
    let (ax, ay) = (of_a[0].id, of_a[1].id);
    let bx = tx.reference_terms_of(b.id).unwrap()[0].id;
    let mut named: Vec<ReferenceTermId> = tx
        .reference_terms_named("x", &[a.id, b.id])
        .unwrap()
        .iter()
        .map(|r| r.id)
        .collect();
    named.sort();
    assert_eq!(named, [ax, bx]);
    assert_eq!(tx.reference_terms_named("x", &[b.id]).unwrap().len(), 1);
    assert!(tx.reference_terms_named("x", &[]).unwrap().is_empty());
    tx.update_reference_term(ay, "0", Some(9)).unwrap();
    assert_eq!(
        tx.reference_terms_named("y", &[a.id]).unwrap()[0],
        ReferenceTermRecord {
            id: ay,
            vocabulary: a.id,
            name: "y".into(),
            source_category: "0".into(),
            count: Some(9)
        }
    );
    assert!(tx.update_reference_term(ay, "4", Some(u64::MAX)).is_err());
    assert_eq!(
        tx.reference_terms_named("y", &[a.id]).unwrap()[0].count,
        Some(9),
        "不变"
    );

    let x = tx.insert_term("x", TermCategory::Unknown, &[]).unwrap();
    let z = tx.insert_term("z", TermCategory::General, &[]).unwrap();
    tx.insert_term("y", TermCategory::Unknown, &[]).unwrap();
    assert_eq!(
        tx.unknown_terms()
            .unwrap()
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["x", "y"]
    );
    let mut unknown: Vec<(TermId, ReferenceTermId)> = tx
        .unknown_term_references(&[b.id])
        .unwrap()
        .into_iter()
        .map(|(t, r)| (t, r.id))
        .collect();
    unknown.sort();
    assert_eq!(unknown, [(x, bx)]);
    assert_eq!(tx.unknown_term_references(&[a.id, b.id]).unwrap().len(), 3);

    // 等价成员
    let g = EquivalenceGroupId(ulid::Ulid(10));
    let g2 = EquivalenceGroupId(ulid::Ulid(11));
    tx.insert_equivalence_group(g, t).unwrap();
    tx.insert_equivalence_group(g2, t).unwrap();
    assert!(tx.insert_equivalence_group(g, t).is_err());
    tx.insert_equivalence_member(g, MemberRef::Library(z))
        .unwrap();
    tx.insert_equivalence_member(g, MemberRef::Reference(ax))
        .unwrap();
    assert!(
        tx.insert_equivalence_member(g, MemberRef::Reference(ay))
            .is_err(),
        "每个参考词库在一组中至多一个成员"
    );
    tx.insert_equivalence_member(g2, MemberRef::Reference(ay))
        .unwrap();
    assert!(
        tx.insert_equivalence_member(g2, MemberRef::Library(z))
            .is_err(),
        "一个词条至多在一个组中"
    );
    assert!(
        tx.insert_equivalence_member(g2, MemberRef::Reference(ReferenceTermId(999)))
            .is_err()
    );
    tx.insert_equivalence_member(g, MemberRef::Library(x))
        .unwrap();
    tx.insert_equivalence_member(g, MemberRef::Reference(bx))
        .unwrap();
    assert_eq!(
        tx.equivalence_members(g).unwrap(),
        [
            MemberRef::Library(x),
            MemberRef::Library(z),
            MemberRef::Reference(ax),
            MemberRef::Reference(bx)
        ]
    );
    assert_eq!(
        tx.equivalence_group_of(MemberRef::Reference(bx)).unwrap(),
        Some(g)
    );
    assert_eq!(
        tx.equivalence_group_of(MemberRef::Library(TermId(99)))
            .unwrap(),
        None
    );
    assert_eq!(
        tx.library_equivalents(ax)
            .unwrap()
            .iter()
            .map(|t| t.name.as_str())
            .collect::<Vec<_>>(),
        ["x", "z"]
    );
    assert!(tx.library_equivalents(ay).unwrap().is_empty());
    let mut members_a = tx.equivalence_members_in(a.id).unwrap();
    members_a.sort();
    assert_eq!(members_a, [ax, ay]);

    // 外键：被等价成员引用的词条与它所在的参考词库不能删除；有成员的组不能删除
    assert!(tx.delete_reference_terms(&[ax]).is_err());
    assert!(tx.delete_reference_vocabulary(a.id).is_err());
    assert!(tx.delete_equivalence_group(g2).is_err());
    assert!(
        tx.delete_equivalence_member(MemberRef::Reference(ay))
            .unwrap()
    );
    assert!(
        !tx.delete_equivalence_member(MemberRef::Reference(ay))
            .unwrap()
    );
    tx.delete_equivalence_group(g2).unwrap();
    assert!(
        tx.delete_equivalence_member(MemberRef::Reference(ax))
            .unwrap()
    );
    tx.delete_reference_terms(&[ay]).unwrap();
    // ID 不复用：删掉最大的 ID 之后新插入的词条拿到更大的 ID
    let last = tx.reference_terms_of(b.id).unwrap()[0].id;
    tx.delete_reference_terms(&[ay]).unwrap();
    tx.insert_reference_terms(a.id, &[input("w", "", None)])
        .unwrap();
    let w = tx.reference_terms_named("w", &[a.id]).unwrap()[0].id;
    assert!(w > last && w > ay, "{w} > {last}");
    tx.delete_reference_vocabulary(a.id).unwrap();
    assert!(tx.reference_vocabulary(a.id).unwrap().is_none());
    assert!(tx.reference_terms_named("w", &[a.id]).unwrap().is_empty());
    assert_eq!(tx.reference_vocabularies().unwrap().len(), 1);
    tx.commit().unwrap();
}

/// 词条的弃用、镜像、直接蕴含与等价组时间的端口一致性：同一组操作在内存实现与 SQLite 上的结果（包括违反约束时
/// 的错误）相同。descrit-store 的测试用 SQLite 调用它，本 crate 的测试用内存实现调用它。
pub fn term_port_conformance(store: &dyn Store) {
    let mut tx = store.begin().unwrap();
    let a = tx.insert_term("a", TermCategory::General, &[]).unwrap();
    let b = tx.insert_term("b", TermCategory::General, &[]).unwrap();
    let c = tx.insert_term("c", TermCategory::General, &[]).unwrap();
    let fresh = tx.term(a).unwrap().unwrap();
    assert_eq!(
        (
            fresh.deprecated,
            fresh.replaced_by,
            fresh.mirror_of,
            fresh.entity
        ),
        (false, None, None, None)
    );
    let dep = |replaced_by: Option<TermId>| Deprecation {
        deprecated: true,
        replaced_by,
    };
    // 弃用与替代：外键与 CHECK
    tx.set_term_deprecation(a, dep(Some(b))).unwrap();
    let t = tx.term(a).unwrap().unwrap();
    assert_eq!(t.deprecation(), dep(Some(b)));
    assert_eq!(tx.terms_replaced_by(b).unwrap(), [a]);
    assert!(tx.terms_replaced_by(a).unwrap().is_empty());
    assert!(
        tx.set_term_deprecation(c, dep(Some(TermId(999)))).is_err(),
        "替代词条不存在"
    );
    assert!(
        tx.set_term_deprecation(c, dep(Some(c))).is_err(),
        "替代为自身"
    );
    assert!(
        tx.set_term_deprecation(
            c,
            Deprecation {
                deprecated: false,
                replaced_by: Some(b)
            }
        )
        .is_err(),
        "没有弃用却有替代"
    );
    tx.set_term_deprecation(a, Deprecation::default()).unwrap();
    assert_eq!(
        tx.term(a).unwrap().unwrap().deprecation(),
        Deprecation::default()
    );
    assert!(tx.terms_replaced_by(b).unwrap().is_empty());
    // 镜像：外键、CHECK 与一对一
    tx.set_term_mirror(a, Some(b)).unwrap();
    tx.set_term_mirror(b, Some(a)).unwrap();
    assert_eq!(tx.term(b).unwrap().unwrap().mirror_of, Some(a));
    assert!(tx.set_term_mirror(c, Some(b)).is_err(), "b 已是 a 的镜像");
    assert!(tx.set_term_mirror(c, Some(c)).is_err(), "镜像为自身");
    assert!(tx.set_term_mirror(c, Some(TermId(999))).is_err(), "不存在");
    tx.set_term_mirror(a, None).unwrap();
    tx.set_term_mirror(c, Some(b)).unwrap();
    assert_eq!(tx.term(c).unwrap().unwrap().mirror_of, Some(b));
    // 直接蕴含
    tx.set_implications(a, &[c, b]).unwrap();
    assert_eq!(tx.implied_terms(a).unwrap(), [b, c]);
    assert!(tx.implied_terms(b).unwrap().is_empty());
    // 参考词条按 ID 读取；组的修改时间（不存在的组不报错）
    let v = ReferenceVocabularyRecord {
        id: VocabularyId(ulid::Ulid(7)),
        name: "v".into(),
        origin: descrit_domain::VocabularyOrigin::File {
            file_name: None,
            format: descrit_domain::ReferenceFormat::Lines,
        },
        enabled: true,
        priority: 0,
        category_map: Default::default(),
        tags_sha256: None,
        verbatim_list: None,
        note: None,
        term_count: 0,
        source_counts: BTreeMap::new(),
        created_at: Timestamp::from_unix_millis(0),
        updated_at: Timestamp::from_unix_millis(0),
    };
    tx.insert_reference_vocabulary(&v).unwrap();
    tx.insert_reference_terms(
        v.id,
        &[ReferenceTermInput {
            name: "x".into(),
            source_category: String::new(),
            count: Some(3),
        }],
    )
    .unwrap();
    let x = tx.reference_terms_named("x", &[v.id]).unwrap()[0].clone();
    assert_eq!(tx.reference_term(x.id).unwrap(), Some(x.clone()));
    assert_eq!(
        tx.reference_term(ReferenceTermId(x.id.0 + 100)).unwrap(),
        None
    );
    let g = EquivalenceGroupId(ulid::Ulid(8));
    tx.insert_equivalence_group(g, Timestamp::from_unix_millis(0))
        .unwrap();
    tx.touch_equivalence_group(g, Timestamp::from_unix_millis(5))
        .unwrap();
    tx.touch_equivalence_group(
        EquivalenceGroupId(ulid::Ulid(9)),
        Timestamp::from_unix_millis(5),
    )
    .unwrap();
    tx.insert_equivalence_member(g, MemberRef::Library(a))
        .unwrap();
    tx.insert_equivalence_member(g, MemberRef::Reference(x.id))
        .unwrap();
    assert_eq!(
        tx.library_equivalents(x.id)
            .unwrap()
            .iter()
            .map(|t| t.id)
            .collect::<Vec<_>>(),
        [a]
    );
    tx.commit().unwrap();
}

/// 实体与问题的端口一致性：同一组操作在内存实现与 SQLite 上的结果（包括违反约束时的错误）相同。只检查成功
/// 之后的状态（失败的写入由调用方回滚整个事务）。计数（issue_counts、open_issues）在内存实现中于提交时核对，
/// 在 SQLite 上由调用方另外用 SQL 核对。
pub fn entity_issue_port_conformance(store: &dyn Store) {
    let t = Timestamp::from_unix_millis;
    let mut tx = store.begin().unwrap();
    let alice = tx
        .insert_term("alice", TermCategory::Character, &[])
        .unwrap();
    let bob = tx.insert_term("bob", TermCategory::Character, &[]).unwrap();
    let hat = tx.insert_term("hat", TermCategory::General, &[]).unwrap();
    let entity = |n: u128, kind: EntityKind, name: &str| EntityRecord {
        id: EntityId(ulid::Ulid(n)),
        kind,
        name: name.into(),
        note: Some("n".into()),
        created_at: t(1),
        updated_at: t(1),
    };
    // 实体：同一 kind 中名称唯一，不同 kind 可以同名
    let e = entity(1, EntityKind::Character, "Alice");
    tx.insert_entity(&e).unwrap();
    assert!(tx.insert_entity(&e).is_err(), "ID 重复");
    assert!(
        tx.insert_entity(&entity(2, EntityKind::Character, "Alice"))
            .is_err(),
        "同一 kind 同名"
    );
    tx.insert_entity(&entity(3, EntityKind::Object, "Alice"))
        .unwrap();
    let mut b = entity(4, EntityKind::Character, "Bob");
    tx.insert_entity(&b).unwrap();
    b.name = "Alice".into();
    assert!(tx.update_entity(&b).is_err(), "改名与同一 kind 的实体冲突");
    b.name = "Bobby".into();
    b.note = None;
    b.updated_at = t(5);
    tx.update_entity(&b).unwrap();
    assert_eq!(tx.entity(b.id).unwrap(), Some(b.clone()));
    assert_eq!(
        tx.entity_named(EntityKind::Character, "Alice").unwrap(),
        Some(e.clone())
    );
    assert_eq!(tx.entity_named(EntityKind::Artist, "Alice").unwrap(), None);
    assert_eq!(tx.entity(EntityId(ulid::Ulid(99))).unwrap(), None);
    // 身份词条：外键
    tx.set_term_entity(alice, Some(e.id)).unwrap();
    assert!(
        tx.set_term_entity(bob, Some(EntityId(ulid::Ulid(99))))
            .is_err(),
        "实体不存在"
    );
    assert_eq!(tx.term(alice).unwrap().unwrap().entity, Some(e.id));
    assert_eq!(tx.entity_terms(e.id).unwrap(), [alice]);
    assert!(tx.entity_terms(b.id).unwrap().is_empty());
    // 固有属性：整体替换，外键与主键
    tx.set_entity_intrinsics(e.id, &[hat, bob]).unwrap();
    assert_eq!(tx.entity_intrinsics(e.id).unwrap(), [bob, hat]);
    tx.set_entity_intrinsics(e.id, &[hat]).unwrap();
    assert_eq!(tx.entity_intrinsics(e.id).unwrap(), [hat]);
    assert!(tx.set_entity_intrinsics(e.id, &[bob, bob]).is_err(), "重复");
    assert!(
        tx.set_entity_intrinsics(e.id, &[TermId(999)]).is_err(),
        "词条不存在"
    );
    assert!(
        tx.set_entity_intrinsics(EntityId(ulid::Ulid(99)), &[hat])
            .is_err(),
        "实体不存在"
    );
    // 删除：仍被引用时失败（外键）
    tx.set_entity_intrinsics(e.id, &[hat]).unwrap();
    assert!(tx.delete_entity(e.id).is_err(), "仍有身份词条与固有属性");
    tx.set_term_entity(alice, None).unwrap();
    assert!(tx.delete_entity(e.id).is_err(), "仍有固有属性");
    tx.set_entity_intrinsics(e.id, &[]).unwrap();
    tx.delete_entity(e.id).unwrap();
    assert_eq!(tx.entity(e.id).unwrap(), None);
    assert_eq!(tx.term(alice).unwrap().unwrap().entity, None);

    // 问题：资源要有基准行（open_issues 由 open 的 pending_proposals 问题维护）
    let asset = Asset {
        id: AssetId::parse(&"c".repeat(64)).unwrap(),
        media: MediaType::Png,
        byte_size: 1,
        width: 1,
        height: 1,
        origin: AssetOrigin::Imported,
        title: "c".into(),
        imported_at: t(0),
    };
    tx.insert_asset(&asset).unwrap();
    tx.insert_blob("h", "{}").unwrap();
    tx.insert_baseline(&asset.id, "h").unwrap();
    let on_asset = IssueSubject::Asset(asset.id.clone());
    let on_term = IssueSubject::Term(alice);
    let first = Issue::open(
        IssueId(ulid::Ulid(10)),
        IssueKind::PendingProposals,
        on_asset.clone(),
        None,
        t(10),
    );
    tx.insert_issue(&first).unwrap();
    assert_eq!(tx.issue(first.id).unwrap(), Some(first.clone()));
    assert_eq!(
        tx.current_issue(IssueKind::PendingProposals, &on_asset)
            .unwrap(),
        Some(first.clone())
    );
    assert_eq!(
        tx.current_issue(IssueKind::UnknownTerms, &on_asset)
            .unwrap(),
        None,
        "按类型区分"
    );
    let second = Issue::open(
        IssueId(ulid::Ulid(11)),
        IssueKind::PendingProposals,
        on_asset.clone(),
        None,
        t(11),
    );
    assert!(
        tx.insert_issue(&second).is_err(),
        "同一主题至多一个 current"
    );
    let mut wrong = second.clone();
    wrong.subject = on_term.clone();
    assert!(tx.insert_issue(&wrong).is_err(), "主题与类型不对应");
    let mut bad = second.clone();
    bad.current = false;
    assert!(tx.insert_issue(&bad).is_err(), "open 一定是 current");
    let mut snapshot = Issue::open(
        IssueId(ulid::Ulid(12)),
        IssueKind::UnknownTerms,
        on_term.clone(),
        Some(r#"{"x":1}"#.into()),
        t(12),
    );
    tx.insert_issue(&snapshot).unwrap();
    // 忽略后条件消失：不再是 current，同一主题可以开新的问题
    let mut dismissed = first.clone();
    assert!(dismissed.dismiss(t(20)));
    tx.update_issue(&dismissed).unwrap();
    assert_eq!(
        tx.issues_with_status(&[], IssueStatus::Dismissed).unwrap(),
        [dismissed.clone()]
    );
    assert!(dismissed.condition_gone(t(21)));
    tx.update_issue(&dismissed).unwrap();
    assert_eq!(
        tx.current_issue(IssueKind::PendingProposals, &on_asset)
            .unwrap(),
        None
    );
    tx.insert_issue(&second).unwrap();
    let mut revived = dismissed.clone();
    revived.current = true;
    assert!(tx.update_issue(&revived).is_err(), "已有别的 current 问题");
    revived.status = IssueStatus::Open;
    revived.closed_at = None;
    assert!(tx.update_issue(&revived).is_err(), "同上");
    // update 只改状态列：快照与创建时间不变
    assert!(snapshot.condition_gone(t(30)));
    let mut sent = snapshot.clone();
    sent.ref_json = None;
    sent.created_at = t(99);
    tx.update_issue(&sent).unwrap();
    assert_eq!(tx.issue(snapshot.id).unwrap(), Some(snapshot.clone()));
    // 列表：按状态与类型，created_at、issue_id 升序
    assert_eq!(
        tx.issues_with_status(&[], IssueStatus::Open).unwrap(),
        std::slice::from_ref(&second)
    );
    assert_eq!(
        tx.issues_with_status(&[IssueKind::UnknownTerms], IssueStatus::Resolved)
            .unwrap(),
        [snapshot.clone()]
    );
    assert!(
        tx.issues_with_status(&[IssueKind::BatchFailed], IssueStatus::Resolved)
            .unwrap()
            .is_empty()
    );
    // 删除该主题的全部问题（不论状态）
    assert_eq!(
        tx.delete_issues_of(IssueKind::PendingProposals, &on_asset)
            .unwrap(),
        2
    );
    assert_eq!(tx.issue(first.id).unwrap(), None);
    assert_eq!(
        tx.delete_issues_of(IssueKind::PendingProposals, &on_asset)
            .unwrap(),
        0
    );
    // 留下一个 open 的 pending_proposals 问题，调用方核对计数
    tx.insert_issue(&Issue::open(
        IssueId(ulid::Ulid(13)),
        IssueKind::PendingProposals,
        on_asset,
        None,
        t(40),
    ))
    .unwrap();
    // 条件需要的读取
    assert_eq!(tx.pending_proposal_count(&asset.id).unwrap(), 0);
    assert!(tx.baseline_term_ids(&asset.id).unwrap().is_empty());
    assert_eq!(tx.term_usage(alice).unwrap(), 0);
    assert_eq!(tx.term_usage(TermId(999)).unwrap(), 0);
    tx.commit().unwrap();
}

/// 抽检批次的端口一致性：同一组操作在 SQLite（descrit-store）与内存实现上得到相同的结果与错误。计数由存储层
/// 维护（SQLite 的触发器、内存实现的计算），这里逐步核对；同一资源同时至多在一个 open 批次中。
pub fn batch_port_conformance(store: &dyn Store) {
    use descrit_domain::BaselineContent;

    let t = Timestamp::from_unix_millis;
    let id = |c: char| AssetId::parse(&c.to_string().repeat(64)).unwrap();
    let (a1, a2, a3, a4, a5) = (id('1'), id('2'), id('3'), id('4'), id('5'));
    let mut tx = store.begin().unwrap();
    // 导入并自动填充为修订 1 的草稿（清除之后再导入同一个文件时同样如此）
    let import = |tx: &mut Box<dyn Tx + '_>, a: &AssetId| {
        tx.insert_blob("h0", "{}").unwrap();
        tx.insert_blob("h1", "{\"x\":1}").unwrap();
        tx.insert_asset(&Asset {
            id: a.clone(),
            media: MediaType::Png,
            byte_size: 1,
            width: 1,
            height: 1,
            origin: AssetOrigin::Imported,
            title: format!("t{}", &a.as_str()[..1]),
            imported_at: t(0),
        })
        .unwrap();
        tx.insert_baseline(a, "h0").unwrap();
        tx.write_baseline(&BaselineWrite {
            asset_id: a.clone(),
            revision: 1,
            review_state: ReviewState::Draft,
            protected: a == &a3,
            content_hash: "h1".into(),
            content: BaselineContent::default(),
            term_ids: Vec::new(),
            item_terms: Vec::new(),
            updated_at: t(1),
        })
        .unwrap();
    };
    for a in [&a1, &a2, &a3, &a4, &a5] {
        import(&mut tx, a);
    }
    let candidates = tx
        .entry_candidates(&[a3.clone(), id('9'), a1.clone()])
        .unwrap();
    assert_eq!(
        candidates,
        [
            EntryCandidate {
                asset_id: a3.clone(),
                status: AssetStatus::Active,
                review_state: ReviewState::Draft,
                revision: 1,
                content_hash: "h1".into(),
                protected: true,
                open_batch: None,
            },
            EntryCandidate {
                asset_id: a1.clone(),
                status: AssetStatus::Active,
                review_state: ReviewState::Draft,
                revision: 1,
                content_hash: "h1".into(),
                protected: false,
                open_batch: None,
            },
        ],
        "保持给定顺序，不存在的跳过"
    );

    let batch = |n: u128| ReviewBatchRecord {
        id: BatchId(ulid::Ulid(n)),
        title: format!("b{n}"),
        sample_rate: 0.5,
        sample_seed: "seed".into(),
        pass_threshold: 0.9,
        defect_threshold: 0.1,
        status: BatchStatus::Open,
        counts: BatchCounters {
            members: 99, // 写入时忽略
            ..BatchCounters::default()
        },
        decided_excluded: None,
        job_id: None,
        created_at: t(2),
        decided_at: None,
        closed_at: None,
    };
    let b1 = batch(1);
    tx.insert_review_batch(&b1).unwrap();
    assert!(tx.insert_review_batch(&b1).is_err(), "ID 重复");
    let stored = tx.review_batch(b1.id).unwrap().unwrap();
    assert_eq!(stored.counts, BatchCounters::default(), "计数从 0 开始");
    assert_eq!(stored.title, "b1");
    assert_eq!(tx.review_batch(BatchId(ulid::Ulid(77))).unwrap(), None);

    let member = |b: BatchId, a: &AssetId, rank: u64, sampled: bool| BatchMemberRecord {
        batch: b,
        asset: a.clone(),
        entry_revision: 1,
        entry_hash: "h1".into(),
        entry_protected: a == &a3,
        sampled,
        sample_rank: rank,
        verdict: sampled.then_some(BatchVerdict::Pending),
        verdict_revision: None,
        promotion: None,
        defect: false,
        detached: false,
    };
    tx.insert_batch_members(&[
        member(b1.id, &a1, 0, true),
        member(b1.id, &a2, 1, false),
        member(b1.id, &a3, 2, false),
        member(b1.id, &a4, 3, true),
    ])
    .unwrap();
    let counts = |tx: &mut Box<dyn Tx + '_>| tx.review_batch(b1.id).unwrap().unwrap().counts;
    assert_eq!(
        counts(&mut tx),
        BatchCounters {
            members: 4,
            sampled: 2,
            pending: 2,
            ..BatchCounters::default()
        }
    );
    assert_eq!(tx.baseline(&a1).unwrap().unwrap().open_batch, Some(b1.id));
    assert_eq!(
        tx.batch_member(b1.id, &a3).unwrap(),
        Some(member(b1.id, &a3, 2, false))
    );
    assert_eq!(tx.batch_member(b1.id, &a5).unwrap(), None);
    // 约束
    let b2 = batch(2);
    tx.insert_review_batch(&b2).unwrap();
    assert!(
        tx.insert_batch_members(&[member(b2.id, &a1, 0, true)])
            .is_err(),
        "同一资源同时至多在一个 open 批次中"
    );
    assert!(
        tx.insert_batch_members(&[member(b1.id, &a1, 9, true)])
            .is_err(),
        "(批次, 资源) 重复"
    );
    assert!(
        tx.insert_batch_members(&[member(b1.id, &a5, 0, false)])
            .is_err(),
        "(批次, 名次) 重复"
    );
    assert!(
        tx.insert_batch_members(&[member(b2.id, &a5, 0, false), member(b2.id, &a4, 0, false)])
            .is_err(),
        "同一次写入中 (批次, 名次) 重复"
    );
    assert!(
        tx.insert_batch_members(&[member(b2.id, &a5, 0, false), member(b2.id, &a1, 1, false)])
            .is_err(),
        "第二个成员已在另一个 open 批次中：整次写入都不生效"
    );
    assert_eq!(tx.batch_member(b2.id, &a5).unwrap(), None);
    assert_eq!(tx.review_batch(b2.id).unwrap().unwrap().counts.members, 0);
    assert!(
        tx.insert_batch_members(&[member(b2.id, &id('9'), 0, false)])
            .is_err(),
        "资源没有基准行"
    );
    let mut bad = member(b2.id, &a5, 0, true);
    bad.verdict = None;
    assert!(
        tx.insert_batch_members(&[bad]).is_err(),
        "抽中的成员必须有结论"
    );
    let mut bad = member(b2.id, &a5, 0, true);
    bad.promotion = Some(Promotion::Skipped);
    assert!(
        tx.insert_batch_members(&[bad]).is_err(),
        "抽中的成员没有升级结果"
    );
    let mut bad = member(b2.id, &a5, 0, true);
    bad.verdict_revision = Some(2);
    assert!(
        tx.insert_batch_members(&[bad]).is_err(),
        "pending 没有结论修订"
    );
    assert_eq!(tx.baseline(&a5).unwrap().unwrap().open_batch, None);
    assert_eq!(
        tx.entry_candidates(std::slice::from_ref(&a1)).unwrap()[0].open_batch,
        Some(b1.id)
    );

    // 结论
    let mut m1 = member(b1.id, &a1, 0, true);
    m1.verdict = Some(BatchVerdict::Pass);
    m1.verdict_revision = Some(2);
    tx.update_batch_member(&m1).unwrap();
    assert_eq!(tx.batch_member(b1.id, &a1).unwrap(), Some(m1.clone()));
    let c = counts(&mut tx);
    assert_eq!((c.pending, c.pass, c.fixed), (1, 1, 0));
    assert!(
        tx.update_batch_member(&member(b1.id, &a5, 0, false))
            .is_err(),
        "成员不存在"
    );
    // excluded：抽中、pending 的成员进出回收站，清除后仍计入
    assert_eq!(tx.pending_memberships(&a4).unwrap(), [b1.id]);
    assert!(tx.pending_memberships(&a1).unwrap().is_empty(), "已有结论");
    tx.set_asset_status(
        std::slice::from_ref(&a4),
        AssetStatus::Active,
        AssetStatus::Trashed,
        t(3),
    )
    .unwrap();
    assert_eq!(counts(&mut tx).excluded, 1);
    tx.set_asset_status(
        std::slice::from_ref(&a4),
        AssetStatus::Trashed,
        AssetStatus::Active,
        t(3),
    )
    .unwrap();
    assert_eq!(counts(&mut tx).excluded, 0);
    tx.set_asset_status(
        std::slice::from_ref(&a4),
        AssetStatus::Active,
        AssetStatus::Trashed,
        t(3),
    )
    .unwrap();
    // 结论在资源不是 active 时改变（不会经人工提交发生，只核对计数的定义）
    let mut m4 = member(b1.id, &a4, 3, true);
    m4.verdict = Some(BatchVerdict::Fixed);
    tx.update_batch_member(&m4).unwrap();
    assert_eq!((counts(&mut tx).excluded, counts(&mut tx).fixed), (0, 1));
    m4.verdict = Some(BatchVerdict::Pending);
    tx.update_batch_member(&m4).unwrap();
    assert_eq!(counts(&mut tx).excluded, 1);

    // 状态写入与 still_sampled
    let state = |a: &AssetId, rev: u64, st: ReviewState, protected: bool, b: Option<BatchId>| {
        BaselineState {
            asset_id: a.clone(),
            revision: rev,
            review_state: st,
            protected,
            review_batch: b,
            updated_at: t(4),
        }
    };
    tx.set_baseline_state(&state(&a2, 2, ReviewState::Sampled, false, Some(b1.id)))
        .unwrap();
    let r = tx.baseline(&a2).unwrap().unwrap();
    assert_eq!(
        (r.revision, r.review_state, r.protected, r.review_batch),
        (2, ReviewState::Sampled, false, Some(b1.id))
    );
    assert_eq!(r.updated_at, Some(t(4)));
    assert_eq!(counts(&mut tx).still_sampled, 1);
    assert!(
        tx.set_baseline_state(&state(&a3, 2, ReviewState::Draft, false, Some(b1.id)))
            .is_err(),
        "review_batch 只在 sampled 时"
    );
    assert!(
        tx.set_baseline_state(&state(&a3, 2, ReviewState::Sampled, true, None))
            .is_err(),
        "protected 只在 draft 时"
    );
    assert!(
        tx.set_baseline_state(&state(
            &a3,
            2,
            ReviewState::Sampled,
            false,
            Some(BatchId(ulid::Ulid(77)))
        ))
        .is_err(),
        "批次不存在"
    );
    let write = |a: &AssetId, rev: u64, st: ReviewState| BaselineWrite {
        asset_id: a.clone(),
        revision: rev,
        review_state: st,
        protected: false,
        content_hash: "h1".into(),
        content: BaselineContent::default(),
        term_ids: Vec::new(),
        item_terms: Vec::new(),
        updated_at: t(5),
    };
    tx.write_baseline(&write(&a2, 3, ReviewState::Sampled))
        .unwrap();
    assert_eq!(
        tx.baseline(&a2).unwrap().unwrap().review_batch,
        Some(b1.id),
        "仍是 sampled 时保留"
    );
    tx.write_baseline(&write(&a2, 4, ReviewState::Verified))
        .unwrap();
    assert_eq!(tx.baseline(&a2).unwrap().unwrap().review_batch, None);
    assert_eq!(counts(&mut tx).still_sampled, 0);
    assert_eq!(
        tx.baseline(&a2).unwrap().unwrap().open_batch,
        Some(b1.id),
        "写入不改 open_batch"
    );

    // 升级结果与缺陷
    let mut m2 = member(b1.id, &a2, 1, false);
    m2.promotion = Some(Promotion::Promoted);
    m2.defect = true;
    tx.update_batch_member(&m2).unwrap();
    let mut m3 = member(b1.id, &a3, 2, false);
    m3.promotion = Some(Promotion::Skipped);
    tx.update_batch_member(&m3).unwrap();
    assert_eq!(
        tx.batch_task_members(b1.id, MemberSet::Promoted).unwrap(),
        [(a2.clone(), "t2".to_string())]
    );
    assert!(
        tx.batch_task_members(b1.id, MemberSet::Unpromoted)
            .unwrap()
            .is_empty()
    );
    m2.promotion = Some(Promotion::Revoked);
    tx.update_batch_member(&m2).unwrap();
    let c = counts(&mut tx);
    assert_eq!(
        (c.promoted, c.skipped, c.revoked, c.defects),
        (1, 1, 1, 1),
        "promoted 含之后被撤销的"
    );
    m3.promotion = None;
    tx.update_batch_member(&m3).unwrap();
    assert_eq!(
        tx.batch_task_members(b1.id, MemberSet::Unpromoted).unwrap(),
        [(a3.clone(), "t3".to_string())]
    );
    // 清除 sampled 的资源：still_sampled 减少
    tx.set_baseline_state(&state(&a5, 2, ReviewState::Sampled, false, Some(b2.id)))
        .unwrap();
    assert_eq!(
        tx.review_batch(b2.id)
            .unwrap()
            .unwrap()
            .counts
            .still_sampled,
        1
    );
    tx.set_asset_status(
        std::slice::from_ref(&a5),
        AssetStatus::Active,
        AssetStatus::Trashed,
        t(6),
    )
    .unwrap();
    tx.delete_asset(&a5).unwrap();
    assert_eq!(
        tx.review_batch(b2.id)
            .unwrap()
            .unwrap()
            .counts
            .still_sampled,
        0
    );

    // 批次离开 open：成员随之不再占用名额；状态与时间的更新不改计数
    let before = counts(&mut tx);
    assert_eq!(tx.pending_memberships(&a4).unwrap(), [b1.id]);
    let mut decided = tx.review_batch(b1.id).unwrap().unwrap();
    decided.status = BatchStatus::Passed;
    decided.job_id = Some(JobId(ulid::Ulid(5)));
    decided.decided_at = Some(t(7));
    decided.closed_at = Some(t(8));
    decided.counts = BatchCounters::default();
    // decided_excluded 恰好在 decided_at 有值时有值，且不超过 pending（CHECK）
    assert!(
        tx.update_review_batch(&decided).is_err(),
        "决定了却没有冻结的 excluded"
    );
    decided.decided_excluded = Some(before.pending + 1);
    assert!(tx.update_review_batch(&decided).is_err(), "超过 pending");
    let mut undecided = decided.clone();
    undecided.decided_at = None;
    undecided.decided_excluded = Some(0);
    assert!(tx.update_review_batch(&undecided).is_err(), "没有决定");
    decided.decided_excluded = Some(before.excluded);
    tx.update_review_batch(&decided).unwrap();
    let after = tx.review_batch(b1.id).unwrap().unwrap();
    assert_eq!(
        (
            after.status,
            after.job_id,
            after.decided_at,
            after.closed_at,
            after.decided_excluded
        ),
        (
            BatchStatus::Passed,
            Some(JobId(ulid::Ulid(5))),
            Some(t(7)),
            Some(t(8)),
            Some(before.excluded)
        )
    );
    assert_eq!(after.counts, before);
    assert!(
        tx.pending_memberships(&a4).unwrap().is_empty(),
        "已决定的批次不再列出（展示的 excluded 不再变化）"
    );
    assert_eq!(tx.baseline(&a1).unwrap().unwrap().open_batch, None);
    assert!(tx.update_review_batch(&batch(77)).is_err(), "批次不存在");
    // 名额释放后可以加入另一个 open 批次
    tx.insert_batch_members(&[member(b2.id, &a1, 0, false)])
        .unwrap();
    assert_eq!(tx.baseline(&a1).unwrap().unwrap().open_batch, Some(b2.id));

    // 清除：成员行保留并脱离资源，按清除时的样子计数（抽中、pending 的计入 excluded）
    tx.delete_asset(&a4).unwrap();
    let c = counts(&mut tx);
    assert_eq!(
        (c.excluded, c.members),
        (1, 4),
        "成员行保留，仍计入 excluded"
    );
    let d4 = tx.batch_member(b1.id, &a4).unwrap().unwrap();
    assert_eq!(
        d4,
        BatchMemberRecord {
            detached: true,
            ..m4.clone()
        }
    );
    // 同一个文件再导入（同一个 asset_id、同样的修订）：脱离的行不是它的成员关系
    import(&mut tx, &a4);
    assert_eq!(tx.baseline(&a4).unwrap().unwrap().open_batch, None);
    assert!(tx.pending_memberships(&a4).unwrap().is_empty());
    assert_eq!(
        counts(&mut tx).excluded,
        1,
        "资源又是 active，脱离的行仍计入"
    );
    tx.set_asset_status(
        std::slice::from_ref(&a4),
        AssetStatus::Active,
        AssetStatus::Trashed,
        t(9),
    )
    .unwrap();
    tx.set_asset_status(
        std::slice::from_ref(&a4),
        AssetStatus::Trashed,
        AssetStatus::Active,
        t(9),
    )
    .unwrap();
    assert_eq!(counts(&mut tx).excluded, 1, "进出回收站不改变脱离的行");
    // 脱离的行不记录结论与缺陷，不能重新接上（`detached` 不经 update 写入）
    for change in [
        BatchMemberRecord {
            verdict: Some(BatchVerdict::Pass),
            verdict_revision: Some(2),
            ..d4.clone()
        },
        BatchMemberRecord {
            defect: true,
            ..d4.clone()
        },
        BatchMemberRecord {
            entry_revision: 2,
            ..d4.clone()
        },
    ] {
        assert!(tx.update_batch_member(&change).is_err(), "{change:?}");
    }
    tx.update_batch_member(&BatchMemberRecord {
        detached: false,
        ..d4.clone()
    })
    .unwrap();
    assert_eq!(tx.batch_member(b1.id, &a4).unwrap(), Some(d4.clone()));
    // 再导入的资源可以加入 open 批次；新成员不能是脱离的
    assert!(
        tx.insert_batch_members(&[BatchMemberRecord {
            detached: true,
            ..member(b2.id, &a4, 5, true)
        }])
        .is_err(),
        "新成员不能是脱离的"
    );
    tx.insert_batch_members(&[member(b2.id, &a4, 5, true)])
        .unwrap();
    assert_eq!(tx.baseline(&a4).unwrap().unwrap().open_batch, Some(b2.id));
    assert_eq!(tx.pending_memberships(&a4).unwrap(), [b2.id]);
    assert_eq!(tx.review_batch(b2.id).unwrap().unwrap().counts.excluded, 0);
    assert_eq!(counts(&mut tx).excluded, 1);
    // 未抽中、还没有升级结果的成员被清除后再导入：仍是任务项（标题为空），只能记为 skipped
    tx.delete_asset(&a3).unwrap();
    import(&mut tx, &a3);
    assert_eq!(
        tx.batch_task_members(b1.id, MemberSet::Unpromoted).unwrap(),
        [(a3.clone(), String::new())]
    );
    let d3 = tx.batch_member(b1.id, &a3).unwrap().unwrap();
    assert!(d3.detached);
    assert!(
        tx.update_batch_member(&BatchMemberRecord {
            promotion: Some(Promotion::Promoted),
            ..d3.clone()
        })
        .is_err(),
        "脱离的成员不升级"
    );
    let skipped = BatchMemberRecord {
        promotion: Some(Promotion::Skipped),
        ..d3.clone()
    };
    tx.update_batch_member(&skipped).unwrap();
    assert_eq!(counts(&mut tx).skipped, 1);
    assert!(tx.update_batch_member(&d3).is_err(), "skipped 之后不再改变");
    tx.commit().unwrap();
}

/// 一条调用记录（测试用）：一次 503 之后成功、一张图像。
pub fn sample_call(
    n: u128,
    asset: &AssetId,
    step: descrit_domain::CallStep,
    job: JobId,
) -> descrit_domain::CallRecord {
    use descrit_domain::{
        CallAttempt, CallAttemptKind, CallExtraction, CallId, CallImage, CallOutcome, CallPrompt,
        CallRecord, CallRequest, CallResponse, CallStep, CallUsage, LlmReplyVerdict,
    };
    let t = Timestamp::from_unix_millis(1_795_581_060_000 + n as i64);
    let attempt = |kind: CallAttemptKind, status: u16, body: &str| CallAttempt {
        kind,
        started_at: t,
        request: CallRequest {
            method: "POST".into(),
            url: "http://10.0.0.5:9000/v1/chat/completions".into(),
            body: r#"{"image":{"$image":0},"text":"描述"}"#.into(),
        },
        response: CallResponse {
            status: Some(status),
            error: None,
            latency_ms: 12.5,
            body: Some(body.into()),
            body_bytes: body.len() as u64,
            truncated: false,
        },
        extracted: (status == 200 && step == CallStep::Description).then(|| {
            CallExtraction::new(
                Some("{\"nl\":\"A cat.\"}".into()),
                Some("thinking".into()),
                Some("stop".into()),
                Some(CallUsage {
                    input_tokens: 10,
                    output_tokens: 5,
                }),
                LlmReplyVerdict::Ok,
            )
        }),
    };
    CallRecord {
        call_id: CallId(ulid::Ulid(n)),
        asset_id: asset.clone(),
        step,
        job_id: job,
        item_key: asset.to_string(),
        provider: "llm:local/qwen".into(),
        provider_version: "qwen@-".into(),
        params_hash: "a".repeat(64),
        started_at: t,
        finished_at: t,
        outcome: CallOutcome::Ok,
        error: None,
        proposal_ids: vec![ProposalId(ulid::Ulid(n + 1000))],
        prompt: (step == CallStep::Description).then(|| CallPrompt {
            preset: descrit_domain::prompt::PresetId::Builtin(
                descrit_domain::prompt::PromptPurpose::AcquireDescription,
            ),
            version: 1,
            sha256: "b".repeat(64),
            prompt_version: "desc.v2".into(),
            body_length: 42,
        }),
        attempts: vec![
            attempt(CallAttemptKind::Initial, 503, "{\"error\":\"busy\"}"),
            attempt(CallAttemptKind::Retry, 200, "{\"ok\":true}"),
        ],
        images: vec![CallImage {
            index: 0,
            media_type: "image/jpeg".into(),
            width: 10,
            height: 20,
            bytes: 100,
            sha256: "c".repeat(64),
            max_edge: 1568,
        }],
        truncated: false,
        decode_edge: 1568,
    }
}

/// 提示词预设与调用记录的端口一致性：名称唯一、版本不可变且随预设删除、调用记录每个资源每步一条（整条替换、
/// 资源不存在时不写、随资源清除）。
pub fn prompt_call_port_conformance(store: &dyn Store) {
    use descrit_domain::prompt::{PromptPreset, PromptPurpose, PromptVersion};
    use descrit_domain::{CallId, CallStep, UserPresetId};
    let t = Timestamp::from_unix_millis;
    let purpose = PromptPurpose::AcquireDescription;
    let preset = |n: u128, name: &str| PromptPreset {
        id: UserPresetId(ulid::Ulid(n)),
        purpose,
        name: name.into(),
        created_at: t(1),
        updated_at: t(1),
    };
    let version = |n: u32, body: &str| PromptVersion {
        version: n,
        body: body.into(),
        sha256: descrit_domain::prompt::body_sha256(body),
        created_at: Some(t(i64::from(n) * 10)),
    };
    let mut tx = store.begin().unwrap();
    let b = preset(2, "b");
    let a = preset(3, "a");
    tx.put_prompt_preset(&b).unwrap();
    tx.put_prompt_preset(&a).unwrap();
    assert!(
        tx.put_prompt_preset(&preset(4, "a")).is_err(),
        "同一用途中名称唯一"
    );
    assert_eq!(
        tx.prompt_presets(None).unwrap(),
        [a.clone(), b.clone()],
        "按名称"
    );
    assert_eq!(tx.prompt_presets(Some(purpose)).unwrap().len(), 2);
    // 改名：created_at 不变
    let renamed = PromptPreset {
        name: "c".into(),
        created_at: t(99),
        updated_at: t(5),
        ..b.clone()
    };
    tx.put_prompt_preset(&renamed).unwrap();
    let stored = tx.prompt_preset(b.id).unwrap().unwrap();
    assert_eq!(
        (stored.name.as_str(), stored.created_at, stored.updated_at),
        ("c", t(1), t(5))
    );
    assert_eq!(
        tx.prompt_preset(UserPresetId(ulid::Ulid(99))).unwrap(),
        None
    );
    // 版本：降序；同一版本号不能再写；预设不存在时失败
    assert_eq!(tx.latest_prompt_version(b.id).unwrap(), None);
    tx.insert_prompt_version(b.id, &version(1, "one")).unwrap();
    tx.insert_prompt_version(b.id, &version(2, "two\nlines"))
        .unwrap();
    tx.insert_prompt_version(a.id, &version(1, "other"))
        .unwrap();
    assert!(
        tx.insert_prompt_version(b.id, &version(2, "again"))
            .is_err()
    );
    assert!(
        tx.insert_prompt_version(UserPresetId(ulid::Ulid(99)), &version(1, "x"))
            .is_err()
    );
    assert_eq!(
        tx.prompt_versions(b.id).unwrap(),
        [version(2, "two\nlines"), version(1, "one")]
    );
    assert_eq!(
        tx.latest_prompt_version(b.id).unwrap(),
        Some(version(2, "two\nlines"))
    );
    assert_eq!(tx.prompt_version(b.id, 1).unwrap(), Some(version(1, "one")));
    assert_eq!(tx.prompt_version(b.id, 3).unwrap(), None);
    // 删除：连同版本；再删为 false
    assert!(tx.delete_prompt_preset(b.id).unwrap());
    assert!(!tx.delete_prompt_preset(b.id).unwrap());
    assert_eq!(tx.prompt_preset(b.id).unwrap(), None);
    assert!(tx.prompt_versions(b.id).unwrap().is_empty());
    assert_eq!(
        tx.prompt_versions(a.id).unwrap().len(),
        1,
        "其它预设的版本不受影响"
    );
    // 删除后同名可以再建
    tx.put_prompt_preset(&preset(5, "c")).unwrap();

    // 调用记录
    let asset = Asset {
        id: AssetId::parse(&"d".repeat(64)).unwrap(),
        media: MediaType::Png,
        byte_size: 1,
        width: 1,
        height: 1,
        origin: AssetOrigin::Imported,
        title: "d".into(),
        imported_at: t(0),
    };
    tx.insert_asset(&asset).unwrap();
    let job = JobId(ulid::Ulid(50));
    let first = sample_call(1, &asset.id, CallStep::Description, job);
    let encode = |r: &descrit_domain::CallRecord| store.encode_call(r).unwrap();
    tx.put_annotation_call(&encode(&first)).unwrap();
    assert_eq!(
        tx.annotation_call(first.call_id).unwrap(),
        Some(first.clone())
    );
    // 同一资源同一步：整条替换（旧的 call_id 不再存在）
    let second = sample_call(2, &asset.id, CallStep::Description, JobId(ulid::Ulid(51)));
    tx.put_annotation_call(&encode(&second)).unwrap();
    assert_eq!(tx.annotation_call(first.call_id).unwrap(), None);
    assert_eq!(
        tx.annotation_call(second.call_id).unwrap(),
        Some(second.clone())
    );
    let region = sample_call(3, &asset.id, CallStep::Region, job);
    tx.put_annotation_call(&encode(&region)).unwrap();
    assert_eq!(
        tx.annotation_call(region.call_id).unwrap(),
        Some(region.clone())
    );
    assert_eq!(
        tx.annotation_call(second.call_id).unwrap(),
        Some(second.clone())
    );
    // 资源不存在：不写
    let gone = AssetId::parse(&"e".repeat(64)).unwrap();
    let orphan = sample_call(4, &gone, CallStep::Region, job);
    tx.put_annotation_call(&encode(&orphan)).unwrap();
    assert_eq!(tx.annotation_call(orphan.call_id).unwrap(), None);
    // 资源被清除：一并删除
    tx.delete_asset(&asset.id).unwrap();
    assert_eq!(tx.annotation_call(second.call_id).unwrap(), None);
    assert_eq!(tx.annotation_call(region.call_id).unwrap(), None);
    assert_eq!(tx.annotation_call(CallId(ulid::Ulid(77))).unwrap(), None);
    tx.commit().unwrap();
}
