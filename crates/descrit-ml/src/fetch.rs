//! 自动获取（docs/05 §6.2）：按内置清单下载、核对并安装运行库与模型。
//!
//! - 下载的中间文件放在每个任务自己的 staging 目录中：运行库为 `<data>/runtime/managed/.staging/<job_id>/`，
//!   模型为 `<models_dir>/.descrit-staging/<job_id>/`（与安装位置在同一文件系统，可以重命名）。任务失败时保留，
//!   重试与重启后从 `.part` 续传；取消或移除任务时删除；
//! - 来源依次尝试：某个来源失败（网络、长度或哈希不符）就换下一个。内容不符时丢弃该来源下载的内容；续传得到的
//!   文件哈希不符时，先从头再下载一次同一来源（前半段可能来自另一个来源）；
//! - 放置只用「目标不存在时重命名」：Windows 上重命名不能替换已有的目录，被加载的动态库也不能删除，所以从不依赖
//!   替换，删除旧内容失败时只记日志（`Fs` 可注入，测试在 Linux 上模拟这两条语义）。

use std::fs::{self, File};
use std::io::{self, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use descrit_app::{FetchDone, FetchError, FetchObserver, FetchRequest, WD14_DEFAULT_THRESHOLDS};
use descrit_domain::{JobId, VERBATIM_WD14_KAOMOJI};
use descrit_net::{Client, NetError, Policy, redact_url};
use sha2::{Digest, Sha256, Sha512};

use crate::catalog::{FileSpec, ModelSpec, RuntimeSpec};
use crate::manifest::{MANIFEST_FILE, SCHEMA};
use crate::tags::hex;

/// 模型的 staging 根目录（在模型目录中；扫描跳过以 `.` 开头的目录）。
pub(crate) const MODEL_STAGING: &str = ".descrit-staging";
/// 运行库的 staging 根目录（在托管目录中）。
pub(crate) const RUNTIME_STAGING: &str = ".staging";
/// 运行库包在 staging 中的文件名。
const PACKAGE_PART: &str = "package.nupkg.part";
/// 计算哈希与解包时每次读取的块大小（每块检查一次取消标记）。
const CHUNK: usize = 1024 * 1024;

/// 文件系统中语义随平台不同的两个操作。
pub(crate) trait Fs: Send + Sync {
    /// 重命名；目标已存在时的行为随平台不同（Windows 上不能替换已有的目录），调用方保证目标不存在。
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()>;
    /// 删除目录及其内容；Windows 上含有被加载（锁定）的文件时失败。
    fn remove_dir_all(&self, path: &Path) -> io::Result<()>;
}

/// 标准库的实现。
pub(crate) struct StdFs;

impl Fs for StdFs {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        fs::rename(from, to)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        fs::remove_dir_all(path)
    }
}

/// 托管的运行库所在的目录：`<data>/runtime/managed`。
pub(crate) fn managed_root(data_dir: &Path) -> PathBuf {
    data_dir.join("runtime").join("managed")
}

/// 托管的运行库：`<data>/runtime/managed/<版本目录>/<平台默认文件名>`。
pub(crate) fn managed_library(data_dir: &Path, spec: &RuntimeSpec) -> PathBuf {
    managed_root(data_dir)
        .join(&spec.dir)
        .join(&spec.library.name)
}

/// 托管的动态库与清单的比较结果。
#[derive(Debug)]
pub(crate) enum ManagedCheck {
    /// 不存在
    Missing,
    /// 存在，但不是普通文件（跟随符号链接之后）
    NotAFile,
    /// SHA-256 与清单一致
    Matches,
    /// SHA-256 与清单不符（实际的值）
    Mismatch(String),
    /// 无法读取
    Unreadable(io::Error),
}

/// 托管的动态库是否与清单一致：查找运行库（加载前的核对）、清单项的状态与获取前的判断都用它，所以三者的结论
/// 一致。跟随符号链接（与加载时一样）。`sha256` 可以注入（测试；清单状态用按文件戳缓存的版本）。
pub(crate) fn check_managed_library(
    path: &Path,
    expected_sha256: &str,
    sha256: &dyn Fn(&Path) -> io::Result<String>,
) -> ManagedCheck {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => ManagedCheck::Missing,
        Err(e) => ManagedCheck::Unreadable(e),
        Ok(m) if !m.is_file() => ManagedCheck::NotAFile,
        Ok(_) => match sha256(path) {
            Ok(actual) if actual == expected_sha256 => ManagedCheck::Matches,
            Ok(actual) => ManagedCheck::Mismatch(actual),
            Err(e) => ManagedCheck::Unreadable(e),
        },
    }
}

/// 文件的 SHA-256（小写十六进制）。
pub(crate) fn file_sha256(path: &Path) -> io::Result<String> {
    let never = AtomicBool::new(false);
    match digest_file::<Sha256>(path, &never) {
        Ok(d) => Ok(hex(&d)),
        Err(Hashing::Io(e)) => Err(e),
        Err(Hashing::Interrupted) => unreachable!("the cancel flag is never set"),
    }
}

enum Hashing {
    Io(io::Error),
    Interrupted,
}

fn digest_file<D: Digest>(path: &Path, cancel: &AtomicBool) -> Result<Vec<u8>, Hashing> {
    let mut file = File::open(path).map_err(Hashing::Io)?;
    let mut hasher = D::new();
    let mut buf = vec![0; CHUNK];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(Hashing::Interrupted);
        }
        let n = match file.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(Hashing::Io(e)),
        };
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_vec())
}

/// 标准 base64（带填充），与 NuGet 的 packageHash 写法一致。
pub(crate) fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for chunk in bytes.chunks(3) {
        let b = [
            chunk[0],
            chunk.get(1).copied().unwrap_or(0),
            chunk.get(2).copied().unwrap_or(0),
        ];
        let n = (u32::from(b[0]) << 16) | (u32::from(b[1]) << 8) | u32::from(b[2]);
        for (i, shift) in [18, 12, 6, 0].into_iter().enumerate() {
            if i <= chunk.len() {
                out.push(char::from(ALPHABET[((n >> shift) & 63) as usize]));
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// 内置的哈希。
#[derive(Clone, Copy)]
enum Expected<'a> {
    /// 小写十六进制
    Sha256(&'a str),
    /// base64
    Sha512(&'a str),
}

fn io_error(path: &Path, e: &io::Error) -> FetchError {
    FetchError::Io(format!("{}: {e}", path.display()))
}

/// 内容与清单不符（不是某个来源的问题，而是包中的内容与内置的哈希或大小不符）。
fn mismatch(message: String) -> FetchError {
    FetchError::Sources {
        checksum: true,
        message,
    }
}

/// 删除文件或目录（不跟随符号链接）。不存在时成功。
fn remove_path(fs_ops: &dyn Fs, path: &Path) -> io::Result<()> {
    match fs::symlink_metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => fs_ops.remove_dir_all(path),
        Ok(_) => fs::remove_file(path),
    }
}

/// 安装位置的占用情况（执行时判断）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Occupancy {
    Free,
    /// 已按清单安装（与清单一致）：获取直接完成，不下载、不删除
    Installed,
    /// 按清单安装过但已损坏：可以替换
    Damaged,
    /// 被别的内容占用：不覆盖
    Occupied,
}

/// 执行获取所需的一切（由 `OrtModels` 给出）。
pub(crate) struct Fetcher<'a> {
    pub client: Option<&'a Client>,
    pub fs: &'a dyn Fs,
}

impl Fetcher<'_> {
    fn client(&self) -> Result<&Client, FetchError> {
        self.client.ok_or_else(|| FetchError::Sources {
            checksum: false,
            message: "downloads are unavailable: the HTTP client could not be created (see the server log)".into(),
        })
    }

    /// 获取运行库：下载 NuGet 包并核对 SHA-512，取出本平台的动态库并核对 SHA-256，放到托管目录，
    /// 再尽力删除托管目录中的其它版本。
    pub fn runtime(
        &self,
        spec: &RuntimeSpec,
        data_dir: &Path,
        request: &FetchRequest<'_>,
        observer: &mut dyn FetchObserver,
        cancel: &AtomicBool,
    ) -> Result<FetchDone, FetchError> {
        let root = managed_root(data_dir);
        let job_dir = root.join(RUNTIME_STAGING).join(request.job_id.to_string());
        let target = root.join(&spec.dir);
        let target_library = target.join(&spec.library.name);
        // 已与清单一致（例如上次执行在放置之后、记为完成之前被终止，或另一个任务刚装好）：直接完成。
        // 不下载，也不删除——它可能已经被加载
        if matches!(
            check_managed_library(&target_library, &spec.library.sha256, &file_sha256),
            ManagedCheck::Matches
        ) {
            tracing::info!(path = %target.display(), "ONNX Runtime is already installed");
            self.discard_dir(&job_dir);
            self.remove_other_versions(&root, &spec.dir);
            return Ok(FetchDone {
                path: target_library.to_string_lossy().into_owned(),
            });
        }
        let client = self.client()?;
        fs::create_dir_all(&job_dir).map_err(|e| io_error(&job_dir, &e))?;
        let part = job_dir.join(PACKAGE_PART);
        download(
            client,
            (&spec.package_file, spec.package_size),
            &part,
            &|source| spec.url(source),
            Expected::Sha512(&spec.package_sha512),
            0,
            request.sources,
            observer,
            cancel,
        )?;
        observer.file_done(&spec.package_file);

        let install = job_dir.join(&spec.dir);
        remove_path(self.fs, &install).map_err(|e| io_error(&install, &e))?;
        fs::create_dir_all(&install).map_err(|e| io_error(&install, &e))?;
        let library = install.join(&spec.library.name);
        extract(&part, &spec.entry, &library, &spec.library, cancel)?;

        // 原有的托管目录（damaged，或只剩下空目录）：先删除。不符的动态库不会被加载，所以不会被锁定
        remove_path(self.fs, &target).map_err(|e| io_error(&target, &e))?;
        self.fs
            .rename(&install, &target)
            .map_err(|e| io_error(&target, &e))?;
        tracing::info!(path = %target.display(), version = %spec.version, "installed ONNX Runtime");
        self.discard_dir(&job_dir);
        self.remove_other_versions(&root, &spec.dir);
        Ok(FetchDone {
            path: target_library.to_string_lossy().into_owned(),
        })
    }

    /// 获取模型：逐个文件下载并核对 SHA-256，写 manifest.json，放到 `<models_dir>/<model_id>`。
    /// `occupancy` 在放置前判断安装位置的占用情况。
    #[allow(clippy::too_many_arguments)]
    pub fn model(
        &self,
        spec: &ModelSpec,
        models_dir: &Path,
        occupancy: &dyn Fn(&Path) -> Occupancy,
        request: &FetchRequest<'_>,
        observer: &mut dyn FetchObserver,
        cancel: &AtomicBool,
    ) -> Result<FetchDone, FetchError> {
        let job_dir = models_dir
            .join(MODEL_STAGING)
            .join(request.job_id.to_string());
        let target = models_dir.join(&spec.item_id);
        // 已按清单安装（例如上次执行在放置之后、记为完成之前被终止，或另一个任务刚装好）：直接完成，不下载、不替换
        if occupancy(&target) == Occupancy::Installed {
            tracing::info!(model_id = %spec.item_id, "model is already installed");
            self.discard_dir(&job_dir);
            return Ok(FetchDone {
                path: target.to_string_lossy().into_owned(),
            });
        }
        let client = self.client()?;
        let dir = job_dir.join("model");
        fs::create_dir_all(&dir).map_err(|e| io_error(&dir, &e))?;
        let mut base = 0;
        for file in spec.files() {
            let done = dir.join(&file.name);
            // 之前的执行已经下载并核对过（核对后才改名）。复用前重新核对：staging 中的文件可能在两次执行之间
            // 被改动，大小相同不代表内容相同
            if fs::metadata(&done).is_ok_and(|m| m.is_file() && m.len() == file.size) {
                match digest_file::<Sha256>(&done, cancel) {
                    Ok(d) if hex(&d) == file.sha256 => {
                        base += file.size;
                        observer.progress(base, 0);
                        observer.file_done(&file.name);
                        continue;
                    }
                    Ok(_) => {
                        tracing::warn!(path = %done.display(), "a verified download in the staging changed; downloading it again");
                    }
                    Err(Hashing::Interrupted) => return Err(FetchError::Interrupted),
                    Err(Hashing::Io(e)) => {
                        tracing::warn!(path = %done.display(), error = %e, "cannot read a verified download in the staging; downloading it again");
                    }
                }
                fs::remove_file(&done).map_err(|e| io_error(&done, &e))?;
            }
            let part = dir.join(format!("{}.part", file.name));
            download(
                client,
                (&file.name, file.size),
                &part,
                &|source| spec.url(source, &file.name),
                Expected::Sha256(&file.sha256),
                base,
                request.sources,
                observer,
                cancel,
            )?;
            self.fs
                .rename(&part, &done)
                .map_err(|e| io_error(&done, &e))?;
            base += file.size;
            observer.file_done(&file.name);
        }
        write_manifest(&dir, spec)?;

        match occupancy(&target) {
            Occupancy::Free => {}
            Occupancy::Installed => {
                // 下载期间被另外安装好了：保留已有的，丢弃这次下载的
                tracing::info!(model_id = %spec.item_id, "model was installed meanwhile; keeping it");
                self.discard_dir(&job_dir);
                return Ok(FetchDone {
                    path: target.to_string_lossy().into_owned(),
                });
            }
            Occupancy::Occupied => {
                return Err(FetchError::Occupied(format!(
                    "{} is already occupied by a model that was not installed from the catalog",
                    target.display()
                )));
            }
            Occupancy::Damaged => {
                // 先把原目录移到 staging 中，放入新的之后再删除；放入失败时移回原处
                let old = job_dir.join("old");
                remove_path(self.fs, &old).map_err(|e| io_error(&old, &e))?;
                self.fs
                    .rename(&target, &old)
                    .map_err(|e| io_error(&target, &e))?;
                if let Err(e) = self.fs.rename(&dir, &target) {
                    if let Err(back) = self.fs.rename(&old, &target) {
                        tracing::error!(path = %target.display(), error = %back, "cannot move the damaged model back");
                    }
                    return Err(io_error(&target, &e));
                }
                tracing::info!(model_id = %spec.item_id, "replaced the damaged model");
                self.discard_dir(&job_dir);
                return Ok(FetchDone {
                    path: target.to_string_lossy().into_owned(),
                });
            }
        }
        self.fs
            .rename(&dir, &target)
            .map_err(|e| io_error(&target, &e))?;
        tracing::info!(model_id = %spec.item_id, path = %target.display(), "installed model");
        self.discard_dir(&job_dir);
        Ok(FetchDone {
            path: target.to_string_lossy().into_owned(),
        })
    }

    /// 删除一个任务的 staging 目录（两处都看）。失败只记日志。
    pub fn discard(&self, roots: &[PathBuf], job_id: JobId) {
        for root in roots {
            self.discard_dir(&root.join(job_id.to_string()));
        }
    }

    /// 删除不属于 `keep` 的 staging 目录，返回删除的数目。
    pub fn sweep(&self, roots: &[PathBuf], keep: &[JobId]) -> usize {
        let keep: Vec<String> = keep.iter().map(ToString::to_string).collect();
        let mut removed = 0;
        for root in roots {
            let Ok(read) = fs::read_dir(root) else {
                continue;
            };
            for item in read.flatten() {
                let name = item.file_name();
                if keep.iter().any(|k| name == k.as_str()) {
                    continue;
                }
                let path = item.path();
                match remove_path(self.fs, &path) {
                    Ok(()) => {
                        tracing::info!(path = %path.display(), "removed stale download staging");
                        removed += 1;
                    }
                    Err(e) => {
                        tracing::warn!(path = %path.display(), error = %e, "cannot remove stale download staging")
                    }
                }
            }
        }
        removed
    }

    /// 尽力删除托管目录中的其它版本（例如 Windows 上仍被加载的旧版本会删除失败，下次再试）。
    pub fn remove_other_versions(&self, root: &Path, current: &str) {
        let Ok(read) = fs::read_dir(root) else {
            return;
        };
        for item in read.flatten() {
            let name = item.file_name();
            if name == current || name == RUNTIME_STAGING {
                continue;
            }
            let path = item.path();
            match remove_path(self.fs, &path) {
                Ok(()) => {
                    tracing::info!(path = %path.display(), "removed another managed ONNX Runtime version")
                }
                Err(e) => {
                    tracing::info!(path = %path.display(), error = %e, "cannot remove another managed ONNX Runtime version yet")
                }
            }
        }
    }

    fn discard_dir(&self, path: &Path) {
        if let Err(e) = remove_path(self.fs, path) {
            tracing::warn!(path = %path.display(), error = %e, "cannot remove download staging");
        }
    }
}

/// 下载一个文件（文件名与大小）到 `part` 并核对，来源依次尝试。`base` 为之前的文件已在本地的字节数（进度用）。
#[allow(clippy::too_many_arguments)]
fn download(
    client: &Client,
    (name, size): (&str, u64),
    part: &Path,
    url: &dyn Fn(&str) -> String,
    expected: Expected<'_>,
    base: u64,
    sources: &[String],
    observer: &mut dyn FetchObserver,
    cancel: &AtomicBool,
) -> Result<(), FetchError> {
    let mut failures = Vec::new();
    let mut checksum = false;
    for source in sources {
        if cancel.load(Ordering::SeqCst) {
            return Err(FetchError::Interrupted);
        }
        observer.source(name, source);
        let url = url(source);
        let shown = redact_url(&url);
        // 续传得到的文件哈希不符时从头再试一次同一来源
        let mut restarted = false;
        loop {
            let mut last = fs::metadata(part).map_or(0, |m| m.len()).min(size);
            observer.progress(base + last, 0);
            let result = client.download(
                &url,
                part,
                size,
                &Policy::PublicHttps,
                &mut |have| {
                    let received = have.saturating_sub(last);
                    last = have;
                    observer.progress(base + have, received);
                },
                cancel,
            );
            match result {
                Ok(downloaded) => {
                    if verify(part, expected, cancel)? {
                        tracing::info!(file = %name, url = %shown, fetched = downloaded.fetched, "downloaded and verified");
                        return Ok(());
                    }
                    let _ = fs::remove_file(part);
                    if downloaded.resumed_from > 0 && !restarted {
                        tracing::warn!(file = %name, url = %shown, "resumed download does not match the catalog checksum; downloading again from the start");
                        restarted = true;
                        continue;
                    }
                    tracing::warn!(file = %name, url = %shown, "downloaded content does not match the catalog checksum; discarded");
                    checksum = true;
                    failures.push(format!(
                        "{shown}: content does not match the catalog checksum"
                    ));
                    break;
                }
                Err(NetError::Cancelled) => return Err(FetchError::Interrupted),
                Err(NetError::Io(m)) => return Err(FetchError::Io(m)),
                Err(e) => {
                    if e.is_content_mismatch() {
                        let _ = fs::remove_file(part);
                    }
                    tracing::warn!(file = %name, url = %shown, error = %e, "download failed; trying the next source");
                    failures.push(format!("{shown}: {e}"));
                    break;
                }
            }
        }
    }
    Err(FetchError::Sources {
        checksum,
        message: format!("{}: all sources failed ({})", name, failures.join("; ")),
    })
}

/// 核对下载完成的文件。
fn verify(path: &Path, expected: Expected<'_>, cancel: &AtomicBool) -> Result<bool, FetchError> {
    let result = match expected {
        Expected::Sha256(hex_digest) => {
            digest_file::<Sha256>(path, cancel).map(|d| hex(&d) == hex_digest)
        }
        Expected::Sha512(b64) => digest_file::<Sha512>(path, cancel).map(|d| base64(&d) == b64),
    };
    result.map_err(|e| match e {
        Hashing::Io(e) => io_error(path, &e),
        Hashing::Interrupted => FetchError::Interrupted,
    })
}

/// 从包（zip）中取出 `entry` 写到 `dest`：解压后的大小不能超过清单中的大小，SHA-256 必须一致。
fn extract(
    package: &Path,
    entry: &str,
    dest: &Path,
    spec: &FileSpec,
    cancel: &AtomicBool,
) -> Result<(), FetchError> {
    let file = File::open(package).map_err(|e| io_error(package, &e))?;
    let mut archive = zip::ZipArchive::new(BufReader::new(file))
        .map_err(|e| mismatch(format!("the package is not a valid zip file: {e}")))?;
    let mut source = archive
        .by_name(entry)
        .map_err(|e| mismatch(format!("{entry}: not found in the package: {e}")))?;
    if source.size() > spec.size {
        return Err(mismatch(format!(
            "{entry}: {} bytes in the package, the catalog expects {}",
            source.size(),
            spec.size
        )));
    }
    let mut out = File::create(dest).map_err(|e| io_error(dest, &e))?;
    let mut hasher = Sha256::new();
    let mut total = 0u64;
    let mut buf = vec![0; CHUNK];
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err(FetchError::Interrupted);
        }
        let n = match source.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(mismatch(format!("{entry}: cannot decompress: {e}"))),
        };
        total += n as u64;
        if total > spec.size {
            return Err(mismatch(format!(
                "{entry}: larger than the {} bytes the catalog expects",
                spec.size
            )));
        }
        hasher.update(&buf[..n]);
        out.write_all(&buf[..n]).map_err(|e| io_error(dest, &e))?;
    }
    out.sync_all().map_err(|e| io_error(dest, &e))?;
    let actual = hex(&hasher.finalize());
    if total != spec.size || actual != spec.sha256 {
        return Err(mismatch(format!(
            "{entry}: sha256 is {actual} ({total} bytes), the catalog expects {} ({} bytes)",
            spec.sha256, spec.size
        )));
    }
    Ok(())
}

/// 按清单写模型目录的 manifest.json。`source.url` 用上游页面（不随所选的镜像变化）。
fn write_manifest(dir: &Path, spec: &ModelSpec) -> Result<(), FetchError> {
    let manifest = serde_json::json!({
        "schema": SCHEMA,
        "name": spec.name,
        "task": "tagger",
        "architecture": "wd14",
        "files": {
            "model": { "path": spec.model.name, "sha256": spec.model.sha256 },
            "tags": { "path": spec.tags.name, "sha256": spec.tags.sha256 },
        },
        "thresholds": {
            "general": WD14_DEFAULT_THRESHOLDS.general,
            "character": WD14_DEFAULT_THRESHOLDS.character,
        },
        "verbatim": VERBATIM_WD14_KAOMOJI,
        "source": {
            "url": spec.homepage(),
            "revision": spec.revision,
            "license": spec.license,
        },
    });
    let path = dir.join(MANIFEST_FILE);
    let mut bytes = serde_json::to_vec_pretty(&manifest).expect("a JSON value serializes");
    bytes.push(b'\n');
    let mut file = File::create(&path).map_err(|e| io_error(&path, &e))?;
    file.write_all(&bytes)
        .and_then(|()| file.sync_all())
        .map_err(|e| io_error(&path, &e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_the_standard_alphabet() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foob"), "Zm9vYg==");
        assert_eq!(base64(&[0xfb, 0xff, 0xbf]), "+/+/");
        // SHA-512 的 base64 为 88 个字符
        assert_eq!(base64(&Sha512::digest(b"x")).len(), 88);
    }
}
