//! 端口的内存实现，只用于本 crate 的测试。

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::hash::{Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use descrit_domain::{
    Asset, AssetId, AssetOrigin, AssetStatus, Collection, CollectionId, CollectionKind,
    ExecutionProvider, ItemResult, ItemStatus, Job, JobError, JobId, JobItem, JobStatus, MediaType,
    ModelProblem, Proposal, ProposalId, ProposalKind, ProposalStatus, RatingScores, ReferenceSize,
    ResourceClass, ReviewState, Source, TermCategory, TermId, TermTrait, Timestamp, UploadSession,
    UploadSessionId, UploadState, item_error_retryable, near_key,
};

use crate::{
    App, BaselineRecord, BaselineWrite, Cas, Clock, Event, EventSink, IdGen, ImageDecoder,
    ImageInfo, ImportRoot, ItemState, JobWaker, LoadedSession, LocalFiles, ManifestSource,
    MediaError, ModelError, ModelInfo, ModelRegistry, Models, OpenedFile, Ports, PreparedInput,
    RevisionRecord, RgbaImage, RuntimeStatus, StagedBlob, Step, Store, StoreError, StoreResult,
    TableTag, TagCategory, TagTable, TaggerOutput, TaggerSession, TermRecord, Thresholds,
    Thumbnailer, Tx, UploadStaging,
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
    pub vocabulary_imports: BTreeMap<String, String>,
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

struct MemTx {
    shared: Shared,
    s: MemState,
}

impl Store for MemStore {
    fn begin(&self) -> StoreResult<Box<dyn Tx + '_>> {
        let s = self.0.lock().unwrap().clone();
        Ok(Box::new(MemTx {
            shared: self.0.clone(),
            s,
        }))
    }
}

impl Tx for MemTx {
    fn commit(self: Box<Self>) -> StoreResult<()> {
        let mut g = self.shared.lock().unwrap();
        let s = self.s;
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
        g.vocabulary_imports = s.vocabulary_imports;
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
        self.s.assets.remove(id);
        self.s.sources.retain(|s| &s.asset_id != id);
        self.s.members.retain(|(_, a)| a != id);
        self.s.baselines.remove(id);
        self.s.revisions.retain(|(a, _), _| a != id);
        self.s.proposals.retain(|_, p| &p.asset_id != id);
        let referenced: HashSet<String> = self
            .s
            .baselines
            .values()
            .map(|b| b.content_hash.clone())
            .chain(self.s.revisions.values().map(|r| r.content_hash.clone()))
            .collect();
        self.s.blobs.retain(|h, _| referenced.contains(h));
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
        self.s.terms.insert(
            id,
            TermRecord {
                id,
                name: name.to_string(),
                category,
                traits,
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

    fn implied_closure(&mut self, starts: &[TermId]) -> StoreResult<HashSet<TermId>> {
        let mut seen: HashSet<TermId> = starts.iter().copied().collect();
        let mut stack: Vec<TermId> = starts.to_vec();
        while let Some(t) = stack.pop() {
            for (_, implied) in self.s.implications.iter().filter(|(from, _)| *from == t) {
                if seen.insert(*implied) {
                    stack.push(*implied);
                }
            }
        }
        Ok(seen)
    }

    fn vocabulary_imported(&mut self, tags_sha256: &str) -> StoreResult<bool> {
        Ok(self.s.vocabulary_imports.contains_key(tags_sha256))
    }

    fn record_vocabulary_import(
        &mut self,
        tags_sha256: &str,
        model_id: &str,
        _at: Timestamp,
    ) -> StoreResult<()> {
        self.s
            .vocabulary_imports
            .insert(tags_sha256.to_string(), model_id.to_string());
        Ok(())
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
        let referenced = self.s.baselines.values().any(|b| b.content_hash == hash)
            || self.s.revisions.values().any(|r| r.content_hash == hash);
        Ok(!referenced && self.s.blobs.remove(hash).is_some())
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
            },
        );
        Ok(())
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
        tags: tags
            .iter()
            .map(|(name, category, _)| TableTag {
                name: name.to_string(),
                category: *category,
                verbatim: descrit_domain::WD14_KAOMOJI.contains(name),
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
}

/// 假的模型注册表（不需要 ONNX Runtime）。
pub struct FakeModels {
    state: Mutex<FakeModelsState>,
    infers: Arc<AtomicUsize>,
    fail_infer: Arc<std::sync::atomic::AtomicBool>,
}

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
            }),
            infers: Arc::new(AtomicUsize::new(0)),
            fail_infer: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        }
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
        }
    }

    fn rescan(&self) -> ModelRegistry {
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
        };
        let roots = vec![ImportRoot {
            path: PathBuf::from("/roots"),
            label: "roots".into(),
        }];
        Self {
            app: Arc::new(App::new(ports, roots)),
            models,
            shared,
            clock,
            events,
            waker,
        }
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
            },
        );
        id
    }

    /// 依次执行全部可执行的任务，直到没有任务。
    pub fn run_all(&self) {
        while let Some(id) = self
            .app
            .claim_next_job(&[ResourceClass::Cpu, ResourceClass::Gpu])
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
