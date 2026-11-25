//! 端口的内存实现，只用于本 crate 的测试。

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::hash::{Hash, Hasher};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use descrit_domain::{
    Asset, AssetId, AssetOrigin, AssetStatus, Collection, CollectionId, ItemResult, ItemStatus,
    Job, JobError, JobId, JobItem, JobStatus, MediaType, ResourceClass, Source, Timestamp,
    UploadSession, UploadSessionId, UploadState,
};

use crate::{
    App, Cas, Clock, Event, EventSink, IdGen, ImageInfo, ImportRoot, ItemState, JobWaker,
    LocalFiles, MediaError, OpenedFile, Ports, StagedBlob, Step, Store, StoreResult, Thumbnailer,
    Tx, UploadStaging,
};

#[derive(Clone, Debug)]
pub struct MemItem {
    pub item: JobItem,
    pub status: ItemStatus,
    pub error: Option<JobError>,
    pub asset_id: Option<AssetId>,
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
        Ok(())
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

    fn next_runnable_job(&mut self, classes: &[ResourceClass]) -> StoreResult<Option<Job>> {
        Ok(self
            .s
            .jobs
            .values()
            .filter(|j| {
                j.status == JobStatus::Queued && !j.held && classes.contains(&j.resource_class)
            })
            .min_by_key(|j| (j.created_at, j.id))
            .cloned())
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
        let mut n = 0;
        for item in self.s.items.entry(job).or_default() {
            let content = item
                .error
                .as_ref()
                .is_some_and(|e| e.code.is_content_error());
            if item.status == ItemStatus::Failed && !content {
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

pub struct Harness {
    pub app: Arc<App>,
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
        let shared: Shared = Arc::default();
        let clock = Arc::new(TestClock(AtomicI64::new(1_795_581_060_000)));
        let events = Arc::new(RecEvents::default());
        let waker = Arc::new(CountWaker::default());
        let ports = Ports {
            store: Arc::new(MemStore(shared.clone())),
            cas: Arc::new(MemCas(shared.clone(), AtomicU64::new(0))),
            thumbs: Arc::new(MemThumbs(shared.clone())),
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
            shared,
            clock,
            events,
            waker,
        }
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
        let mut s = self.shared.lock().unwrap();
        s.assets.insert(id.clone(), (asset, AssetStatus::Active));
        s.cas.insert(id.clone(), bytes);
        id
    }

    /// 依次执行全部可执行的任务，直到没有任务。
    pub fn run_all(&self) {
        while let Some(id) = self.app.claim_next_job(&[ResourceClass::Cpu]).unwrap() {
            while let Step::Continue(_) = self.app.run_job_step(id).unwrap() {}
        }
    }
}

/// 以 PNG 文件头开头的测试内容（内存实现不解码）。
pub fn png_bytes(n: u8) -> Vec<u8> {
    let mut v = b"\x89PNG\r\n\x1a\n".to_vec();
    v.extend_from_slice(&[n; 8]);
    v
}
