//! 导入：服务器本地路径导入与浏览器上传导入，以及单个导入项的处理。

use std::collections::HashSet;
use std::io::{self, Read};
use std::path::{Component, Path, PathBuf};

use descrit_domain::{
    Asset, AssetId, AssetOrigin, CollectionId, CollectionKind, ErrorCode, IMPORTER_LOCAL,
    IMPORTER_UPLOAD, ImportSource, ItemOutcome, ItemResult, ItemStatus, Job, JobError, JobId,
    JobItem, JobParams, MediaType, Source, SourceId, Timestamp, UploadSession, UploadSessionId,
    UploadState, default_title,
};

use crate::{App, AppError, AppResult, Event, MediaErrorKind, Tx};

/// 导入时生成的缩略图尺寸；512 按需生成。
pub const IMPORT_THUMB_SIZE: u32 = 256;

/// 一次 files 请求中已暂存的文件，提交后才成为任务项。
#[derive(Debug)]
pub struct UploadBatch {
    session: UploadSessionId,
    files: Vec<StagedUpload>,
}

#[derive(Debug, Clone)]
pub struct StagedUpload {
    pub key: String,
    pub label: String,
}

impl UploadBatch {
    pub fn len(&self) -> usize {
        self.files.len()
    }

    pub fn is_empty(&self) -> bool {
        self.files.is_empty()
    }
}

/// 待导入路径的解析结果。
enum Resolution {
    /// 在导入根目录内，解析符号链接后的路径
    Inside(String),
    Outside,
    /// 不存在（按最近的存在的上级目录判断在根目录内）
    Missing,
}

/// 导入项在写库之前准备好的内容。
struct Prepared {
    asset_id: AssetId,
    /// 内容此前不存在时，新资源的信息
    new_asset: Option<Asset>,
}

impl App {
    /// 从服务器本地路径导入：校验路径后创建任务，目录在任务执行时扫描。
    pub fn import_paths(
        &self,
        paths: &[String],
        recursive: bool,
        collection_id: Option<CollectionId>,
    ) -> AppResult<JobId> {
        if paths.is_empty() {
            return Err(AppError::Invalid("paths must not be empty".into()));
        }
        // 依次：格式（400）→ 是否在根目录内（403）→ 是否存在（404），每一步都先检查全部路径，
        // 避免用根目录外的路径探测其是否存在
        for raw in paths {
            if raw.contains('\0') {
                return Err(AppError::Invalid("path must not contain NUL".into()));
            }
            if !self.ports.files.is_absolute(Path::new(raw)) {
                return Err(AppError::Invalid(format!("path must be absolute: {raw}")));
            }
        }
        let resolutions = paths
            .iter()
            .map(|raw| self.resolve_import_path(raw))
            .collect::<AppResult<Vec<_>>>()?;
        if let Some((raw, _)) = paths
            .iter()
            .zip(&resolutions)
            .find(|(_, r)| matches!(r, Resolution::Outside))
        {
            return Err(AppError::PathNotAllowed(raw.clone()));
        }
        let mut resolved = Vec::with_capacity(paths.len());
        for (raw, resolution) in paths.iter().zip(resolutions) {
            match resolution {
                Resolution::Inside(real) => resolved.push(real),
                Resolution::Missing => return Err(AppError::NotFound(format!("path {raw}"))),
                Resolution::Outside => unreachable!("checked above"),
            }
        }
        let mut tx = self.ports.store.begin()?;
        check_target_collection(tx.as_mut(), collection_id)?;
        let subject = resolved.join(", ");
        let params = JobParams::Import {
            source: ImportSource::Paths {
                paths: resolved,
                recursive,
            },
            collection_id,
        };
        let job = Job::new(
            JobId(self.ports.ids.ulid()),
            params,
            Some(subject),
            self.ports.clock.now(),
        );
        tx.insert_job(&job)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(job.id));
        self.ports.waker.wake();
        Ok(job.id)
    }

    /// 解析路径并判断是否位于某个导入根目录之内（解析符号链接后判断）。
    fn resolve_import_path(&self, raw: &str) -> AppResult<Resolution> {
        let path = Path::new(raw);
        match self.ports.files.canonicalize(path) {
            Ok(real) if self.within_import_roots(&real) => real
                .into_os_string()
                .into_string()
                .map(Resolution::Inside)
                .map_err(|_| AppError::Invalid(format!("path is not valid UTF-8: {raw}"))),
            Ok(_) => Ok(Resolution::Outside),
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                // 不存在的路径：解析最近的存在的上级目录，再接上其余部分
                if self.within_import_roots(&self.resolve_missing(path)) {
                    Ok(Resolution::Missing)
                } else {
                    Ok(Resolution::Outside)
                }
            }
            Err(e) if !self.within_import_roots(&self.resolve_missing(path)) => {
                tracing::debug!(error = %e, path = raw, "import path outside roots");
                Ok(Resolution::Outside)
            }
            Err(e) => Err(AppError::Io(e)),
        }
    }

    /// 不存在的路径：最近的存在的上级目录解析符号链接后，接上其余部分（按字面规整）。
    /// 这样与导入根目录（同样经过 canonicalize）的形式一致，包括 Windows 的路径前缀。
    fn resolve_missing(&self, path: &Path) -> PathBuf {
        let normalized = lexical_normalize(path);
        let mut rest = Vec::new();
        let mut ancestor = normalized.as_path();
        loop {
            if let Ok(real) = self.ports.files.canonicalize(ancestor) {
                return rest.iter().rev().fold(real, |p, c| p.join(c));
            }
            match (ancestor.parent(), ancestor.file_name()) {
                (Some(parent), Some(name)) => {
                    rest.push(name.to_os_string());
                    ancestor = parent;
                }
                _ => return normalized,
            }
        }
    }

    fn within_import_roots(&self, path: &Path) -> bool {
        self.import_roots
            .iter()
            .any(|root| path.starts_with(&root.path))
    }

    /// 开始一次上传导入：创建会话与任务（queued，finish 之前不参与排队）。
    pub fn create_upload_session(
        &self,
        collection_id: Option<CollectionId>,
        expected_files: Option<u64>,
    ) -> AppResult<(UploadSessionId, JobId)> {
        if expected_files == Some(0) {
            return Err(AppError::Invalid("expected_files must be >= 1".into()));
        }
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let subject = check_target_collection(tx.as_mut(), collection_id)?;
        let session_id = UploadSessionId(self.ports.ids.ulid());
        let params = JobParams::Import {
            source: ImportSource::Upload { session_id },
            collection_id,
        };
        let mut job = Job::new(JobId(self.ports.ids.ulid()), params, subject, now);
        job.held = true;
        job.planned = true;
        job.total = expected_files;
        let session = UploadSession {
            id: session_id,
            job_id: job.id,
            state: UploadState::Open,
            created_at: now,
            last_activity_at: now,
        };
        tx.insert_job(&job)?;
        tx.insert_upload(&session)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(job.id));
        Ok((session_id, job.id))
    }

    /// 开始接收一批文件：会话必须存在且仍然打开。开始接收即算作活动，刷新空闲计时，
    /// 避免接收一大批文件期间会话被判为空闲超时。
    pub fn begin_upload_batch(&self, session_id: UploadSessionId) -> AppResult<UploadBatch> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut session = tx
            .upload(session_id)?
            .ok_or_else(|| AppError::NotFound(format!("upload session {session_id}")))?;
        session.ensure_open(now)?;
        session.last_activity_at = now;
        tx.update_upload(&session)?;
        tx.commit()?;
        Ok(UploadBatch {
            session: session_id,
            files: Vec::new(),
        })
    }

    /// 把一个文件写入暂存区。`name` 为原始文件名（文件夹上传时为相对路径）。
    pub fn stage_upload_file(
        &self,
        batch: &mut UploadBatch,
        name: &str,
        reader: &mut dyn Read,
    ) -> AppResult<()> {
        if name.trim().is_empty() {
            return Err(AppError::Invalid("file part must have a filename".into()));
        }
        let key = ulid_key(self.ports.ids.ulid());
        // 先登记，失败时 abort 也能清理掉写了一半的文件
        batch.files.push(StagedUpload {
            key: key.clone(),
            label: name.to_string(),
        });
        self.ports.staging.write(batch.session, &key, reader)?;
        Ok(())
    }

    /// 提交一批文件为任务项，返回接收的数量。会话已不再打开时丢弃这批文件。
    pub fn commit_upload_batch(&self, batch: UploadBatch) -> AppResult<u64> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let Some(mut session) = tx.upload(batch.session)? else {
            drop(tx);
            self.abort_upload_batch(batch);
            return Err(AppError::NotFound("upload session".into()));
        };
        if let Err(e) = session.ensure_open(now) {
            drop(tx);
            self.abort_upload_batch(batch);
            return Err(e.into());
        }
        let items: Vec<JobItem> = batch
            .files
            .iter()
            .map(|f| JobItem {
                key: f.key.clone(),
                label: f.label.clone(),
            })
            .collect();
        let received = tx.insert_items(session.job_id, &items)?;
        session.last_activity_at = now;
        tx.update_upload(&session)?;
        let mut job = tx
            .job(session.job_id)?
            .ok_or_else(|| AppError::Internal(format!("job of upload session {}", session.id)))?;
        let count = tx.item_count(job.id)?;
        if job.total.is_some_and(|t| t < count) {
            job.total = Some(count);
            tx.update_job(&job)?;
        }
        tx.commit()?;
        self.publish(Event::JobUpdated(job.id));
        Ok(received)
    }

    /// 丢弃一批暂存文件（请求失败时）。
    pub fn abort_upload_batch(&self, batch: UploadBatch) {
        for file in &batch.files {
            if let Err(e) = self.ports.staging.remove(batch.session, &file.key) {
                tracing::warn!(error = %e, "failed to remove staged upload");
            }
        }
    }

    /// 结束上传：任务进入排队并开始处理。
    pub fn finish_upload(&self, session_id: UploadSessionId) -> AppResult<JobId> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut session = tx
            .upload(session_id)?
            .ok_or_else(|| AppError::NotFound(format!("upload session {session_id}")))?;
        session.ensure_open(now)?;
        let mut job = tx
            .job(session.job_id)?
            .ok_or_else(|| AppError::Internal(format!("job of upload session {session_id}")))?;
        session.state = UploadState::Finished;
        session.last_activity_at = now;
        job.held = false;
        job.total = Some(tx.item_count(job.id)?);
        tx.update_upload(&session)?;
        tx.update_job(&job)?;
        tx.commit()?;
        self.publish(Event::JobUpdated(job.id));
        self.ports.waker.wake();
        Ok(job.id)
    }

    /// 取消空闲超时的上传会话，返回取消的数量。
    pub fn expire_upload_sessions(&self) -> AppResult<usize> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut expired = Vec::new();
        for mut session in tx.open_uploads()? {
            if !session.is_expired(now) {
                continue;
            }
            session.state = UploadState::Cancelled;
            tx.update_upload(&session)?;
            if let Some(mut job) = tx.job(session.job_id)?
                && job.request_cancel(now).is_ok()
            {
                let skipped = tx.skip_pending_items(job.id)?;
                job.skip_pending(skipped);
                tx.update_job(&job)?;
            }
            expired.push(session);
        }
        tx.commit()?;
        for session in &expired {
            self.remove_staged_session(session.id);
            self.publish(Event::JobUpdated(session.job_id));
        }
        Ok(expired.len())
    }

    /// 清理上传暂存区：只保留 pending 项与可重试的失败项的文件；已导入、已跳过、因内容失败的项，
    /// 以及不属于任何任务项的文件（中断的批次、已删除的任务）都删除。返回删除的文件与会话目录数。
    ///
    /// `include_open`：是否也清理仍在接收文件的会话。只在启动时为 true，此时没有正在写入的批次；
    /// 运行中清理会误删尚未提交的批次。
    pub fn sweep_upload_staging(&self, include_open: bool) -> AppResult<u64> {
        let mut removed = 0;
        for session in self.ports.staging.sessions()? {
            removed += self.tidy_upload_session(session, include_open)?;
        }
        Ok(removed)
    }

    /// 上传任务结束后清理它的暂存文件。
    pub(crate) fn tidy_finished_upload(&self, job: &Job) {
        if let JobParams::Import {
            source: ImportSource::Upload { session_id },
            ..
        } = &job.params
            && let Err(e) = self.tidy_upload_session(*session_id, false)
        {
            tracing::warn!(error = %e, session = %session_id, "upload staging cleanup failed");
        }
    }

    fn tidy_upload_session(&self, session: UploadSessionId, include_open: bool) -> AppResult<u64> {
        let keep: Option<HashSet<String>> = {
            let mut tx = self.ports.store.begin()?;
            match tx.upload(session)? {
                None => None, // 任务已删除
                Some(s) if s.state == UploadState::Open && !include_open => return Ok(0),
                Some(s) => Some(
                    tx.item_states(s.job_id)?
                        .into_iter()
                        .filter(|i| match i.status {
                            ItemStatus::Pending => true,
                            ItemStatus::Failed => !i.error.is_some_and(|c| c.is_content_error()),
                            ItemStatus::Done | ItemStatus::Skipped => false,
                        })
                        .map(|i| i.key)
                        .collect(),
                ),
            }
        };
        let keys = self.ports.staging.keys(session)?;
        match keep {
            Some(keep) if !keep.is_empty() => {
                let mut removed = 0;
                for key in keys.iter().filter(|k| !keep.contains(*k)) {
                    self.ports.staging.remove(session, key)?;
                    removed += 1;
                }
                Ok(removed)
            }
            _ => {
                self.ports.staging.remove_session(session)?;
                Ok(keys.len() as u64 + 1)
            }
        }
    }

    pub(crate) fn remove_staged_session(&self, session: UploadSessionId) {
        if let Err(e) = self.ports.staging.remove_session(session) {
            tracing::warn!(error = %e, %session, "failed to remove upload staging directory");
        }
    }

    /// 扫描路径导入任务的目录，生成任务项。
    ///
    /// 路径在请求时已经校验过，但任务排队期间目录可能被替换为指向根目录外的符号链接，所以这里重新解析并校验；
    /// 列出的每个文件也再确认一次（遍历期间子目录可能被替换）。打开文件时还会按 inode 做最终校验。
    pub(crate) fn scan_import_paths(
        &self,
        paths: &[String],
        recursive: bool,
    ) -> Result<Vec<JobItem>, JobError> {
        let mut items = Vec::new();
        for raw in paths {
            let root = match self.ports.files.canonicalize(Path::new(raw)) {
                Ok(real) if self.within_import_roots(&real) => real,
                Ok(_) => return Err(outside_roots(raw)),
                Err(e) => return Err(io_job_error(&e, raw)),
            };
            let files = self
                .ports
                .files
                .list_files(&root, recursive)
                .map_err(|e| io_job_error(&e, raw))?;
            let base = root.parent().unwrap_or(&root);
            for file in files {
                match self.ports.files.canonicalize(&file) {
                    Ok(real) if self.within_import_roots(&real) => {}
                    _ => {
                        tracing::warn!(path = %file.display(), "skipping file outside import roots");
                        continue;
                    }
                }
                let label = display_label(file.strip_prefix(base).unwrap_or(&file));
                items.push(JobItem {
                    key: file.to_string_lossy().into_owned(),
                    label,
                });
            }
        }
        Ok(items)
    }

    /// 打开路径导入的一项：打开的文件必须仍在导入根目录内。
    fn open_local(&self, item: &JobItem) -> Result<Box<dyn Read + Send>, JobError> {
        match self.ports.files.open(Path::new(&item.key)) {
            Ok(opened) if self.within_import_roots(&opened.real_path) => Ok(opened.reader),
            Ok(_) => Err(outside_roots(&item.label)),
            Err(e) => Err(io_job_error(&e, &item.label)),
        }
    }

    /// 处理一个导入项：写入 CAS、读取宽高、生成缩略图，然后在一个事务里登记资源、来源、集合成员与任务项结果。
    /// 第二个返回值表示集合的成员或计数可能变化（加入了目标集合，或新增的 active 资源可能计入智能集合）。
    pub(crate) fn import_item(
        &self,
        job_id: JobId,
        source: &ImportSource,
        collection_id: Option<CollectionId>,
        item: &JobItem,
    ) -> AppResult<(ItemResult, bool)> {
        let now = self.ports.clock.now();
        let (importer, original_path, opened) = match source {
            ImportSource::Paths { .. } => (
                IMPORTER_LOCAL,
                Some(item.key.clone()),
                self.open_local(item),
            ),
            ImportSource::Upload { session_id } => (
                IMPORTER_UPLOAD,
                None,
                self.ports
                    .staging
                    .open(*session_id, &item.key)
                    .map_err(|e| io_job_error(&e, &item.label)),
            ),
        };
        let prepared = opened.and_then(|reader| self.prepare_import(reader, &item.label, now));

        let mut tx = self.ports.store.begin()?;
        let mut job = tx
            .job(job_id)?
            .ok_or_else(|| AppError::NotFound(format!("job {job_id}")))?;
        let mut added_to_collection = false;
        let result = match prepared {
            // 准备时内容已存在，但在此之前被清除（正常情况下调度器不会让两者同时执行）：
            // 该项失败，重试即可，而不是因外键错误让整个任务失败
            Ok(prepared)
                if prepared.new_asset.is_none()
                    && tx.asset_status(&prepared.asset_id)?.is_none() =>
            {
                ItemResult::Failed(JobError::new(
                    ErrorCode::Internal,
                    format!("{}: content was removed while importing; retry", item.label),
                ))
            }
            Ok(prepared) => {
                let outcome = match &prepared.new_asset {
                    Some(asset) if tx.insert_asset(asset)? => {
                        // 每个资源在导入时同时建一行基准（revision 0、empty）
                        crate::baseline::init_baseline(
                            tx.as_mut(),
                            &asset.id,
                            descrit_domain::ReferenceSize {
                                width: asset.width,
                                height: asset.height,
                            },
                        )?;
                        ItemOutcome::Added
                    }
                    _ => ItemOutcome::Duplicate,
                };
                tx.insert_source(&Source {
                    id: SourceId(self.ports.ids.ulid()),
                    asset_id: prepared.asset_id.clone(),
                    importer: importer.to_string(),
                    original_name: item.label.clone(),
                    original_path,
                    fetched_at: now,
                })?;
                // 目标集合在任务执行期间被删除时，忽略加入集合这一步
                if let Some(cid) = collection_id
                    && tx
                        .collection(cid)?
                        .is_some_and(|c| c.kind == CollectionKind::Manual)
                {
                    tx.add_members(cid, std::slice::from_ref(&prepared.asset_id), now)?;
                    added_to_collection = true;
                }
                ItemResult::Done {
                    outcome,
                    asset_id: Some(prepared.asset_id),
                }
            }
            Err(error) => ItemResult::Failed(error),
        };
        tx.set_item_result(job_id, &item.key, &result)?;
        job.record(&result);
        tx.update_job(&job)?;
        tx.commit()?;

        // 已导入或因内容失败（重试也不会成功）的上传项，立即删除暂存文件
        let finished_with_file = match &result {
            ItemResult::Done { .. } => true,
            ItemResult::Failed(e) => e.code.is_content_error(),
            ItemResult::Skipped => false,
        };
        if let ImportSource::Upload { session_id } = source
            && finished_with_file
            && let Err(e) = self.ports.staging.remove(*session_id, &item.key)
        {
            tracing::warn!(error = %e, "failed to remove staged upload");
        }
        let added = matches!(
            result,
            ItemResult::Done {
                outcome: ItemOutcome::Added,
                ..
            }
        );
        Ok((result, added_to_collection || added))
    }

    fn prepare_import(
        &self,
        mut reader: Box<dyn Read + Send>,
        label: &str,
        now: Timestamp,
    ) -> Result<Prepared, JobError> {
        let mut head = [0u8; MediaType::SNIFF_LEN];
        let n = read_up_to(&mut reader, &mut head).map_err(|e| io_job_error(&e, label))?;
        let media = MediaType::sniff(&head[..n])
            .ok_or_else(|| JobError::new(ErrorCode::UnsupportedMedia, "unsupported file format"))?;
        let mut chained = (&head[..n]).chain(reader);
        let staged = self
            .ports
            .cas
            .stage(&mut chained)
            .map_err(|e| io_job_error(&e, label))?;
        let asset_id = staged.asset_id.clone();
        let byte_size = staged.byte_size;

        let exists = {
            let mut tx = self.ports.store.begin().map_err(internal_job_error)?;
            tx.asset_status(&asset_id)
                .map_err(internal_job_error)?
                .is_some()
        };
        if exists {
            self.ports.cas.discard(staged);
            return Ok(Prepared {
                asset_id,
                new_asset: None,
            });
        }
        self.ports
            .cas
            .commit(staged)
            .map_err(|e| io_job_error(&e, label))?;

        let path = self.ports.cas.path(&asset_id);
        let decoded = self.ports.thumbs.probe(&path, media).and_then(|info| {
            self.ports
                .thumbs
                .ensure(&asset_id, &path, IMPORT_THUMB_SIZE)
                .map(|_| info)
        });
        let info = match decoded {
            Ok(info) => info,
            Err(e) => {
                // 文件头像图片但无法解码，或超过尺寸上限：不留下 CAS 文件
                let _ = self.ports.cas.remove(&asset_id);
                let _ = self.ports.thumbs.remove_all(&asset_id);
                return Err(match e.kind {
                    MediaErrorKind::TooLarge => {
                        JobError::new(ErrorCode::MediaTooLarge, format!("image is too large: {e}"))
                    }
                    MediaErrorKind::Unreadable => JobError::new(
                        ErrorCode::UnsupportedMedia,
                        format!("cannot decode image: {e}"),
                    ),
                });
            }
        };
        Ok(Prepared {
            asset_id: asset_id.clone(),
            new_asset: Some(Asset {
                id: asset_id,
                media,
                byte_size,
                width: info.width,
                height: info.height,
                origin: AssetOrigin::Imported,
                title: default_title(label),
                imported_at: now,
            }),
        })
    }
}

/// 目标集合必须存在且为手动集合；返回集合名，作为任务对象标签。
fn check_target_collection(tx: &mut dyn Tx, id: Option<CollectionId>) -> AppResult<Option<String>> {
    let Some(id) = id else { return Ok(None) };
    let collection = tx
        .collection(id)?
        .ok_or_else(|| AppError::NotFound(format!("collection {id}")))?;
    if collection.kind != CollectionKind::Manual {
        return Err(AppError::Invalid(format!(
            "collection {id} is not a manual collection"
        )));
    }
    Ok(Some(collection.name))
}

fn ulid_key(id: ulid::Ulid) -> String {
    let mut buf = [0u8; ulid::ULID_LEN];
    id.array_to_str(&mut buf).to_string()
}

fn read_up_to(reader: &mut dyn Read, buf: &mut [u8]) -> io::Result<usize> {
    let mut filled = 0;
    while filled < buf.len() {
        match reader.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(filled)
}

pub(crate) fn io_job_error(e: &io::Error, what: &str) -> JobError {
    let code = match e.kind() {
        io::ErrorKind::NotFound => ErrorCode::NotFound,
        io::ErrorKind::PermissionDenied => ErrorCode::Forbidden,
        _ => ErrorCode::Internal,
    };
    JobError::new(code, format!("{what}: {e}"))
}

/// 任务项标签：相对路径，各平台统一用 `/` 分隔（与浏览器上传的相对路径一致）。
fn display_label(rel: &Path) -> String {
    rel.components()
        .map(|c| c.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/")
}

fn outside_roots(what: &str) -> JobError {
    JobError::new(
        ErrorCode::PathNotAllowed,
        format!("{what}: resolves outside the import roots"),
    )
}

fn internal_job_error(e: impl std::fmt::Display) -> JobError {
    JobError::new(ErrorCode::Internal, e.to_string())
}

/// 按字面规整路径（处理 `.` 与 `..`），用于不存在的路径。
fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::ParentDir => {
                out.pop();
            }
            Component::CurDir => {}
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::{Harness, png_bytes};
    use descrit_domain::{AssetStatus, ItemStatus, JobResult, JobStatus};

    #[test]
    fn path_import_validates_roots_and_existence() {
        let h = Harness::new();
        h.add_file("/roots/a/x.png", png_bytes(1));
        assert!(matches!(
            h.app.import_paths(&["/elsewhere/x.png".into()], true, None),
            Err(AppError::PathNotAllowed(_))
        ));
        assert!(matches!(
            h.app
                .import_paths(&["/roots/a/../../etc".into()], true, None),
            Err(AppError::PathNotAllowed(_))
        ));
        assert!(matches!(
            h.app.import_paths(&["/roots/a/missing".into()], true, None),
            Err(AppError::NotFound(_))
        ));
        assert!(matches!(
            h.app.import_paths(&["relative".into()], true, None),
            Err(AppError::Invalid(_))
        ));
        assert!(matches!(
            h.app.import_paths(&[], true, None),
            Err(AppError::Invalid(_))
        ));
        let smart = h
            .app
            .create_collection(
                "s".into(),
                CollectionKind::Smart,
                None,
                Some(Default::default()),
            )
            .unwrap();
        assert!(matches!(
            h.app.import_paths(&["/roots/a".into()], true, Some(smart)),
            Err(AppError::Invalid(_))
        ));
        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        assert_eq!(h.state().jobs[&id].status, JobStatus::Queued);
        assert!(h.wakes() > 0);
    }

    #[test]
    fn import_counts_duplicates_failures_and_merges_sources() {
        let h = Harness::new();
        h.add_file("/roots/a/one.png", png_bytes(1));
        h.add_file("/roots/a/sub/one-copy.png", png_bytes(1));
        h.add_file("/roots/a/two.png", png_bytes(2));
        h.add_file("/roots/a/notes.txt", b"hello world, not an image".to_vec());
        h.add_file(
            "/roots/a/broken.png",
            [png_bytes(3), b"BAD".to_vec()].concat(),
        );
        let target = h
            .app
            .create_collection("目标".into(), CollectionKind::Manual, None, None)
            .unwrap();

        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, Some(target))
            .unwrap();
        h.run_all();

        let state = h.state();
        let job = &state.jobs[&id];
        assert_eq!(job.status, JobStatus::Done);
        assert_eq!(
            job.result(),
            Some(JobResult::Import {
                added: 2,
                duplicates: 1,
                failed: 2
            })
        );
        assert_eq!((job.total, job.done, job.failed), (Some(5), 3, 2));
        assert_eq!(state.assets.len(), 2);
        assert_eq!(state.sources.len(), 3, "重复内容只新增来源");
        let failed: Vec<_> = state.items[&id]
            .iter()
            .filter(|i| i.status == ItemStatus::Failed)
            .map(|i| (i.item.label.clone(), i.error.as_ref().unwrap().code))
            .collect();
        assert_eq!(
            failed,
            vec![
                ("a/broken.png".to_string(), ErrorCode::UnsupportedMedia),
                ("a/notes.txt".to_string(), ErrorCode::UnsupportedMedia)
            ]
        );
        assert_eq!(state.members.len(), 2, "新增与重复的资源都加入目标集合");
        assert!(state.cas.len() == 2, "无法解码的文件不留在 CAS 中");
        let titles: Vec<_> = state
            .assets
            .values()
            .map(|(a, _)| a.title.clone())
            .collect();
        assert!(titles.contains(&"one".to_string()) && titles.contains(&"two".to_string()));
    }

    /// 新增资源可能改变智能集合的计数；重复与失败项不改变（没有目标集合时）。
    #[test]
    fn step_reports_collection_changes() {
        use crate::Step;
        use descrit_domain::ResourceClass;
        let h = Harness::new();
        h.add_file("/roots/a/1.png", png_bytes(1));
        h.add_file("/roots/a/2.png", png_bytes(1));
        h.add_file("/roots/a/3.txt", b"plain text".to_vec());
        h.app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        let id = h
            .app
            .claim_next_job(&[ResourceClass::Cpu])
            .unwrap()
            .unwrap();
        let mut changed = Vec::new();
        while let Step::Continue(r) = h.app.run_job_step(id).unwrap() {
            changed.push(r.collections_changed);
        }
        // 第一步生成任务项，之后依次为新增、重复、失败
        assert_eq!(changed, vec![false, true, false, false]);
    }

    /// 先检查格式与根目录（403），再检查是否存在（404）：根目录外的路径不暴露其是否存在。
    #[test]
    fn path_errors_are_reported_in_order() {
        let h = Harness::new();
        h.add_file("/roots/a/x.png", png_bytes(1));
        h.add_file("/elsewhere/y.png", png_bytes(2));
        for paths in [
            vec!["/roots/a/missing", "/elsewhere/nope"],
            vec!["/elsewhere/y.png", "/roots/a/missing"],
            vec!["/roots/a/x.png", "/roots/../elsewhere/y.png"],
        ] {
            let paths: Vec<String> = paths.into_iter().map(String::from).collect();
            assert!(
                matches!(
                    h.app.import_paths(&paths, true, None),
                    Err(AppError::PathNotAllowed(_))
                ),
                "{paths:?}"
            );
        }
        assert!(matches!(
            h.app.import_paths(
                &["/roots/a/missing".into(), "/roots/a/x.png".into()],
                true,
                None
            ),
            Err(AppError::NotFound(_))
        ));
        for bad in ["/roots/a/x\0.png", "relative", ""] {
            assert!(
                matches!(
                    h.app
                        .import_paths(&["/roots/a/x.png".into(), bad.into()], true, None),
                    Err(AppError::Invalid(_))
                ),
                "{bad:?}"
            );
        }
    }

    /// 扫描之后文件被替换为指向根目录外的符号链接：该项失败（path_not_allowed），不导入根目录外的内容。
    #[test]
    fn file_swapped_for_link_outside_roots_is_rejected() {
        use crate::Step;
        use descrit_domain::ResourceClass;
        let h = Harness::new();
        h.add_file("/roots/a/1.png", png_bytes(1));
        h.add_file("/roots/a/2.png", png_bytes(2));
        h.add_file("/outside/secret.png", png_bytes(9));
        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        let claimed = h.app.claim_next_job(&[ResourceClass::Cpu]).unwrap();
        assert_eq!(claimed, Some(id));
        assert!(matches!(h.app.run_job_step(id).unwrap(), Step::Continue(_))); // 扫描
        h.link("/roots/a/2.png", "/outside/secret.png");
        while let Step::Continue(_) = h.app.run_job_step(id).unwrap() {}

        let state = h.state();
        let job = &state.jobs[&id];
        assert_eq!((job.added, job.failed), (1, 1));
        let failed = state.items[&id]
            .iter()
            .find(|i| i.status == ItemStatus::Failed)
            .unwrap();
        assert_eq!(failed.item.label, "a/2.png");
        assert_eq!(
            failed.error.as_ref().unwrap().code,
            ErrorCode::PathNotAllowed
        );
        assert_eq!(state.assets.len(), 1);
        assert!(state.sources.iter().all(|s| s.original_name != "a/2.png"));
    }

    /// 任务排队期间目录被替换为指向根目录外的符号链接：扫描时重新校验，任务失败。
    #[test]
    fn directory_swapped_while_queued_fails_the_job() {
        let h = Harness::new();
        h.add_file("/roots/a/1.png", png_bytes(1));
        h.add_file("/outside/secret.png", png_bytes(9));
        let id = h
            .app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        h.link("/roots/a", "/outside");
        h.run_all();
        let state = h.state();
        let job = &state.jobs[&id];
        assert_eq!(job.status, JobStatus::Failed);
        assert_eq!(job.error.as_ref().unwrap().code, ErrorCode::PathNotAllowed);
        assert!(state.assets.is_empty());
    }

    #[test]
    fn duplicate_of_trashed_asset_keeps_status() {
        let h = Harness::new();
        h.add_file("/roots/a/one.png", png_bytes(1));
        h.app
            .import_paths(&["/roots/a".into()], true, None)
            .unwrap();
        h.run_all();
        let asset = h.state().assets.keys().next().unwrap().clone();
        h.app.trash_assets(std::slice::from_ref(&asset)).unwrap();
        h.app
            .import_paths(&["/roots/a/one.png".into()], true, None)
            .unwrap();
        h.run_all();
        assert_eq!(h.state().assets[&asset].1, AssetStatus::Trashed);
        assert_eq!(h.state().sources.len(), 2);
    }

    #[test]
    fn upload_flow_and_states() {
        let h = Harness::new();
        let (session, job_id) = h.app.create_upload_session(None, Some(2)).unwrap();
        let job = h.state().jobs[&job_id].clone();
        assert!(job.held && job.status == JobStatus::Queued && job.total == Some(2));
        assert!(
            h.app
                .claim_next_job(&[descrit_domain::ResourceClass::Cpu])
                .unwrap()
                .is_none(),
            "finish 前不执行"
        );

        let mut batch = h.app.begin_upload_batch(session).unwrap();
        h.app
            .stage_upload_file(&mut batch, "rain/0412.png", &mut png_bytes(7).as_slice())
            .unwrap();
        h.app
            .stage_upload_file(&mut batch, "rain/0413.png", &mut png_bytes(8).as_slice())
            .unwrap();
        h.app
            .stage_upload_file(&mut batch, "rain/0414.png", &mut png_bytes(9).as_slice())
            .unwrap();
        assert_eq!(h.app.commit_upload_batch(batch).unwrap(), 3);
        assert_eq!(
            h.state().jobs[&job_id].total,
            Some(3),
            "实际文件数超过预计时更新总数"
        );

        h.app.finish_upload(session).unwrap();
        assert!(matches!(
            h.app.finish_upload(session),
            Err(AppError::Conflict(_))
        ));
        assert!(matches!(
            h.app.begin_upload_batch(session),
            Err(AppError::Conflict(_))
        ));
        h.run_all();
        let state = h.state();
        assert_eq!(
            state.jobs[&job_id].result(),
            Some(JobResult::Import {
                added: 3,
                duplicates: 0,
                failed: 0
            })
        );
        assert!(state.staged.is_empty(), "导入成功后删除暂存文件");
        assert!(
            state
                .sources
                .iter()
                .all(|s| s.importer == IMPORTER_UPLOAD && s.original_path.is_none())
        );
        let titles: Vec<_> = state
            .assets
            .values()
            .map(|(a, _)| a.title.clone())
            .collect();
        assert!(titles.contains(&"0412".to_string()));
    }

    /// 因内容失败的上传项立即删除暂存文件，且不参与重试。
    #[test]
    fn failed_upload_items_do_not_keep_staging_files() {
        let h = Harness::new();
        let (session, job_id) = h.app.create_upload_session(None, None).unwrap();
        let mut batch = h.app.begin_upload_batch(session).unwrap();
        for (name, bytes) in [
            ("ok.png", png_bytes(1)),
            ("notes.txt", b"plain text".to_vec()),
            ("broken.png", [png_bytes(2), b"BAD".to_vec()].concat()),
        ] {
            h.app
                .stage_upload_file(&mut batch, name, &mut bytes.as_slice())
                .unwrap();
        }
        h.app.commit_upload_batch(batch).unwrap();
        h.app.finish_upload(session).unwrap();
        h.run_all();
        let state = h.state();
        assert_eq!(
            (state.jobs[&job_id].added, state.jobs[&job_id].failed),
            (1, 2)
        );
        assert!(state.staged.is_empty(), "{:?}", state.staged.keys());
        assert!(
            matches!(h.app.retry_job(job_id), Err(AppError::Conflict(_))),
            "只有因内容失败的项：没有可重试的"
        );
    }

    /// 清理暂存区：只保留 pending 项与可重试的失败项；启动时（include_open）也清理打开的会话中未提交的批次。
    #[test]
    fn staging_sweep_keeps_only_needed_files() {
        let h = Harness::new();
        // 已删除的任务留下的会话
        let orphan = UploadSessionId(ulid::Ulid::from_parts(1, 1));
        h.stage_raw(orphan, "LEFTOVER", b"x");
        // 打开的会话：一个已提交的 pending 项，一个中断的批次
        let (open, _) = h.app.create_upload_session(None, None).unwrap();
        let mut batch = h.app.begin_upload_batch(open).unwrap();
        h.app
            .stage_upload_file(&mut batch, "a.png", &mut png_bytes(1).as_slice())
            .unwrap();
        h.app.commit_upload_batch(batch).unwrap();
        let mut interrupted = h.app.begin_upload_batch(open).unwrap();
        h.app
            .stage_upload_file(&mut interrupted, "b.png", &mut png_bytes(2).as_slice())
            .unwrap();
        drop(interrupted);
        let staged =
            |s: UploadSessionId| h.state().staged.keys().filter(|(id, _)| *id == s).count();
        assert_eq!((staged(orphan), staged(open)), (1, 2));

        h.app.sweep_upload_staging(false).unwrap();
        assert_eq!(
            (staged(orphan), staged(open)),
            (0, 2),
            "运行中不动打开的会话"
        );
        h.app.sweep_upload_staging(true).unwrap();
        assert_eq!(staged(open), 1, "启动时删除未提交的批次，保留 pending 项");
    }

    /// 开始接收一批文件时刷新空闲计时：批次接收得慢也不会在提交时被判为超时。
    #[test]
    fn starting_a_batch_refreshes_the_idle_timer() {
        const MINUTE: i64 = 60 * 1000;
        let h = Harness::new();
        let (session, _) = h.app.create_upload_session(None, None).unwrap();
        h.advance(59 * MINUTE);
        let mut batch = h.app.begin_upload_batch(session).unwrap();
        h.app
            .stage_upload_file(&mut batch, "a.png", &mut png_bytes(1).as_slice())
            .unwrap();
        h.advance(30 * MINUTE); // 距创建 89 分钟，距开始接收 30 分钟
        assert_eq!(h.app.expire_upload_sessions().unwrap(), 0);
        assert_eq!(h.app.commit_upload_batch(batch).unwrap(), 1);
    }

    #[test]
    fn idle_upload_sessions_expire() {
        let h = Harness::new();
        let (session, job_id) = h.app.create_upload_session(None, None).unwrap();
        let mut batch = h.app.begin_upload_batch(session).unwrap();
        h.app
            .stage_upload_file(&mut batch, "a.png", &mut png_bytes(1).as_slice())
            .unwrap();
        h.app.commit_upload_batch(batch).unwrap();
        h.advance(descrit_domain::UPLOAD_IDLE_TIMEOUT_MS - 1);
        assert_eq!(h.app.expire_upload_sessions().unwrap(), 0);
        h.advance(2);
        assert_eq!(h.app.expire_upload_sessions().unwrap(), 1);
        let job = h.state().jobs[&job_id].clone();
        assert_eq!((job.status, job.skipped), (JobStatus::Cancelled, 1));
        assert!(h.state().staged.is_empty());
        assert!(matches!(
            h.app.finish_upload(session),
            Err(AppError::Conflict(_))
        ));
    }

    #[test]
    fn upload_batch_is_dropped_when_session_closed_meanwhile() {
        let h = Harness::new();
        let (session, job_id) = h.app.create_upload_session(None, None).unwrap();
        let mut batch = h.app.begin_upload_batch(session).unwrap();
        h.app
            .stage_upload_file(&mut batch, "a.png", &mut png_bytes(1).as_slice())
            .unwrap();
        h.app.cancel_job(job_id).unwrap();
        assert!(matches!(
            h.app.commit_upload_batch(batch),
            Err(AppError::Conflict(_))
        ));
        assert!(h.state().staged.is_empty());
    }
}
