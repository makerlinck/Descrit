//! 文件系统适配器：CAS、上传暂存区、服务器本地文件。

use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use descrit_app::{Cas, LocalFiles, OpenedFile, StagedBlob, UploadStaging};
use descrit_domain::{AssetId, UploadSessionId};
use sha2::{Digest, Sha256};

/// 进程内唯一的临时文件名。
pub(crate) fn temp_name(prefix: &str) -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    format!(
        "{prefix}-{}-{nanos:x}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// 让目录项的变化（新建、重命名）落盘：Unix 上对目录 fsync。
///
/// Windows 上目录不能这样同步（打开目录需要 FILE_FLAG_BACKUP_SEMANTICS，且对目录句柄调用
/// FlushFileBuffers 不保证目录项落盘）；`MoveFileExW(MOVEFILE_WRITE_THROUGH)` 需要 unsafe，
/// 本仓库禁止。Windows 上重命名的持久性依赖 NTFS 的元数据日志，见实现记录。
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

/// 逐级创建目录，并同步每个新建目录的上级目录（目录项本身也要落盘）。
fn create_dir_durable(dir: &Path) -> io::Result<()> {
    if dir.is_dir() {
        return Ok(());
    }
    if let Some(parent) = dir.parent() {
        create_dir_durable(parent)?;
    }
    match fs::create_dir(dir) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(()),
        Err(e) => return Err(e),
    }
    match dir.parent() {
        Some(parent) => sync_dir(parent),
        None => Ok(()),
    }
}

/// `cas/ab/cd/<sha256>`：原始字节，只读。
pub struct FsCas {
    root: PathBuf,
    tmp: PathBuf,
}

impl FsCas {
    /// `tmp` 与 `root` 必须在同一个文件系统上，以便原子重命名。启动时清理遗留的临时文件。
    pub fn new(root: PathBuf, tmp: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        if tmp.exists() {
            fs::remove_dir_all(&tmp)?;
        }
        fs::create_dir_all(&tmp)?;
        Ok(Self { root, tmp })
    }
}

impl Cas for FsCas {
    fn stage(&self, reader: &mut dyn Read) -> io::Result<StagedBlob> {
        let temp_path = self.tmp.join(temp_name("cas"));
        let result = (|| {
            let mut out = BufWriter::new(File::create(&temp_path)?);
            let mut hasher = Sha256::new();
            let mut buf = vec![0u8; 256 * 1024];
            let mut size = 0u64;
            loop {
                let n = match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(e),
                };
                hasher.update(&buf[..n]);
                out.write_all(&buf[..n])?;
                size += n as u64;
            }
            let file = out.into_inner().map_err(|e| e.into_error())?;
            file.sync_all()?;
            let digest: [u8; 32] = hasher.finalize().into();
            Ok(StagedBlob {
                asset_id: AssetId::from_digest(&digest),
                byte_size: size,
                temp_path: temp_path.clone(),
            })
        })();
        if result.is_err() {
            let _ = fs::remove_file(&temp_path);
        }
        result
    }

    fn open(&self, id: &AssetId) -> io::Result<(Box<dyn Read + Send>, u64)> {
        let file = File::open(self.path(id))?;
        let len = file.metadata()?.len();
        Ok((Box::new(file), len))
    }

    fn commit(&self, staged: StagedBlob) -> io::Result<()> {
        let target = self.path(&staged.asset_id);
        if target.exists() {
            let _ = fs::remove_file(&staged.temp_path);
            return Ok(());
        }
        // 临时文件已 fsync（stage）；重命名之后再同步所在目录，保证提交的资源在崩溃后仍有文件
        let dir = target.parent().expect("CAS path has a parent");
        create_dir_durable(dir)?;
        fs::rename(&staged.temp_path, &target)?;
        sync_dir(dir)
    }

    fn discard(&self, staged: StagedBlob) {
        let _ = fs::remove_file(&staged.temp_path);
    }

    fn path(&self, id: &AssetId) -> PathBuf {
        let s = id.as_str();
        self.root.join(&s[0..2]).join(&s[2..4]).join(s)
    }

    fn remove(&self, id: &AssetId) -> io::Result<()> {
        match fs::remove_file(self.path(id)) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// 上传暂存区：`<root>/<session_id>/<key>`。
pub struct FsStaging {
    root: PathBuf,
}

impl FsStaging {
    pub fn new(root: PathBuf) -> io::Result<Self> {
        fs::create_dir_all(&root)?;
        Ok(Self { root })
    }

    fn file(&self, session: UploadSessionId, key: &str) -> io::Result<PathBuf> {
        // key 由服务端生成（ULID）；仍然拒绝路径分隔符，防止越出暂存目录
        if key.is_empty() || key.contains(['/', '\\']) || key.starts_with('.') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid staging key",
            ));
        }
        Ok(self.root.join(session.to_string()).join(key))
    }
}

impl UploadStaging for FsStaging {
    fn write(&self, session: UploadSessionId, key: &str, reader: &mut dyn Read) -> io::Result<u64> {
        // 批次提交后任务项指向这些文件：文件内容与目录项都要落盘
        let path = self.file(session, key)?;
        let dir = path.parent().expect("staging path has a parent");
        create_dir_durable(dir)?;
        let mut out = BufWriter::new(File::create(&path)?);
        let n = io::copy(reader, &mut out)?;
        out.into_inner().map_err(|e| e.into_error())?.sync_all()?;
        sync_dir(dir)?;
        Ok(n)
    }

    fn open(&self, session: UploadSessionId, key: &str) -> io::Result<Box<dyn Read + Send>> {
        Ok(Box::new(File::open(self.file(session, key)?)?))
    }

    fn remove(&self, session: UploadSessionId, key: &str) -> io::Result<()> {
        match fs::remove_file(self.file(session, key)?) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn remove_session(&self, session: UploadSessionId) -> io::Result<()> {
        match fs::remove_dir_all(self.root.join(session.to_string())) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }

    fn sessions(&self) -> io::Result<Vec<UploadSessionId>> {
        let mut out = Vec::new();
        for entry in fs::read_dir(&self.root)? {
            let entry = entry?;
            let name = entry.file_name();
            match name.to_str().map(UploadSessionId::parse) {
                Some(Ok(id)) if entry.file_type()?.is_dir() => out.push(id),
                _ => tracing::warn!(name = ?name, "unexpected entry in upload staging"),
            }
        }
        Ok(out)
    }

    fn keys(&self, session: UploadSessionId) -> io::Result<Vec<String>> {
        let dir = match fs::read_dir(self.root.join(session.to_string())) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
            r => r?,
        };
        let mut out = Vec::new();
        for entry in dir {
            if let Some(name) = entry?.file_name().to_str() {
                out.push(name.to_string());
            }
        }
        Ok(out)
    }
}

/// 解析符号链接后的绝对路径。所有需要比较的路径（导入根目录、数据目录、待导入的文件）都经过这里，
/// 保证形式一致：Windows 上尽量返回不带 `\\?\` 前缀的普通路径（dunce），其它平台等同于 `fs::canonicalize`。
pub fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// 服务器本地文件。
pub struct FsFiles;

impl LocalFiles for FsFiles {
    /// 宿主系统的规则：Windows 上必须带盘符或 UNC 前缀。
    fn is_absolute(&self, path: &Path) -> bool {
        path.is_absolute()
    }

    fn canonicalize(&self, path: &Path) -> io::Result<PathBuf> {
        canonicalize(path)
    }

    fn list_files(&self, path: &Path, recursive: bool) -> io::Result<Vec<PathBuf>> {
        let meta = fs::metadata(path)?;
        if meta.is_file() {
            return Ok(vec![path.to_path_buf()]);
        }
        let mut out = Vec::new();
        walk(path, recursive, &mut out)?;
        out.sort();
        Ok(out)
    }

    fn open(&self, path: &Path) -> io::Result<OpenedFile> {
        // 先打开，再解析真实路径，并确认该路径上的文件就是打开的那个：
        // 路径在两步之间被替换（例如换成指向根目录外的符号链接）时拒绝
        let file = File::open(path)?;
        let real_path = canonicalize(path)?;
        if !same_file(&file, &real_path)? {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "file was replaced while being opened",
            ));
        }
        Ok(OpenedFile {
            reader: Box::new(file),
            real_path,
        })
    }
}

/// 打开的文件与 `path`（已解析符号链接）是否同一个文件。
#[cfg(unix)]
fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    // lstat 不打开文件（命名管道等不会阻塞）
    let (opened, at_path) = (file.metadata()?, fs::symlink_metadata(path)?);
    Ok((opened.dev(), opened.ino()) == (at_path.dev(), at_path.ino()))
}

/// Windows：比较卷序列号与文件索引（same-file 经 GetFileInformationByHandle 读取）。
#[cfg(windows)]
fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let opened = same_file::Handle::from_file(file.try_clone()?)?;
    Ok(opened == same_file::Handle::from_path(path)?)
}

/// 遍历目录：跳过隐藏项（以 `.` 开头）与符号链接，避免越出导入根目录。
fn walk(dir: &Path, recursive: bool, out: &mut Vec<PathBuf>) -> io::Result<()> {
    for entry in fs::read_dir(dir)? {
        let entry = entry?;
        if entry.file_name().to_string_lossy().starts_with('.') {
            continue;
        }
        let kind = entry.file_type()?;
        if kind.is_file() {
            out.push(entry.path());
        } else if kind.is_dir() && recursive {
            walk(&entry.path(), recursive, out)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 同一性校验（各平台都运行，不需要创建符号链接的权限）：打开文件 A 之后，把 B 重命名到 A 的路径上，
    /// 打开的句柄与该路径不再是同一个文件。
    #[test]
    fn identity_check_detects_a_file_replaced_after_opening() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.png");
        fs::write(&path, b"original").unwrap();
        let opened = File::open(&path).unwrap();
        let real = canonicalize(&path).unwrap();
        assert!(same_file(&opened, &real).unwrap(), "未替换时是同一个文件");

        let other = dir.path().join("b.png");
        fs::write(&other, b"replacement").unwrap();
        fs::rename(&other, &path).unwrap();
        assert!(
            !same_file(&opened, &canonicalize(&path).unwrap()).unwrap(),
            "替换后应判为不同的文件"
        );
        // 端口：此时打开的是新文件，同一性校验通过，读到的是新内容
        let mut read = String::new();
        FsFiles
            .open(&path)
            .unwrap()
            .reader
            .read_to_string(&mut read)
            .unwrap();
        assert_eq!(read, "replacement");
    }

    #[test]
    fn durable_dirs_and_staging_writes() {
        let dir = tempfile::tempdir().unwrap();
        let nested = dir.path().join("a").join("b").join("c");
        create_dir_durable(&nested).unwrap();
        create_dir_durable(&nested).unwrap(); // 已存在
        assert!(nested.is_dir());
        sync_dir(&nested).unwrap();

        let staging = FsStaging::new(dir.path().join("uploads")).unwrap();
        let session = UploadSessionId(ulid::Ulid::from_parts(1, 2));
        assert_eq!(staging.write(session, "K1", &mut &b"abc"[..]).unwrap(), 3);
        assert_eq!(staging.keys(session).unwrap(), vec!["K1".to_string()]);
        assert_eq!(staging.sessions().unwrap(), vec![session]);
    }

    #[test]
    fn cas_hashes_and_deduplicates() {
        let dir = tempfile::tempdir().unwrap();
        let cas = FsCas::new(dir.path().join("cas"), dir.path().join("tmp/cas")).unwrap();
        let staged = cas.stage(&mut &b"hello world"[..]).unwrap();
        assert_eq!(
            staged.asset_id.as_str(),
            "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9"
        );
        assert_eq!(staged.byte_size, 11);
        let id = staged.asset_id.clone();
        cas.commit(staged).unwrap();
        let path = cas.path(&id);
        assert!(path.ends_with(format!("b9/4d/{id}")));
        assert_eq!(fs::read(&path).unwrap(), b"hello world");
        let again = cas.stage(&mut &b"hello world"[..]).unwrap();
        let temp = again.temp_path.clone();
        cas.commit(again).unwrap();
        assert!(!temp.exists(), "已存在时丢弃临时文件");
        cas.remove(&id).unwrap();
        cas.remove(&id).unwrap();
        assert!(!path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn listing_skips_hidden_and_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("root");
        fs::create_dir_all(root.join("sub/deeper")).unwrap();
        fs::create_dir_all(root.join(".hidden")).unwrap();
        fs::write(root.join("a.png"), b"a").unwrap();
        fs::write(root.join(".DS_Store"), b"x").unwrap();
        fs::write(root.join(".hidden/h.png"), b"h").unwrap();
        fs::write(root.join("sub/b.png"), b"b").unwrap();
        fs::write(root.join("sub/deeper/c.png"), b"c").unwrap();
        let outside = dir.path().join("outside.png");
        fs::write(&outside, b"o").unwrap();
        std::os::unix::fs::symlink(&outside, root.join("link.png")).unwrap();

        let all = FsFiles.list_files(&root, true).unwrap();
        assert_eq!(
            all,
            vec![
                root.join("a.png"),
                root.join("sub/b.png"),
                root.join("sub/deeper/c.png")
            ]
        );
        assert_eq!(
            FsFiles.list_files(&root, false).unwrap(),
            vec![root.join("a.png")]
        );
        assert_eq!(
            FsFiles.list_files(&root.join("a.png"), true).unwrap(),
            vec![root.join("a.png")]
        );
        assert!(FsFiles.list_files(&root.join("missing"), true).is_err());
    }

    #[test]
    fn staging_rejects_path_keys() {
        let dir = tempfile::tempdir().unwrap();
        let staging = FsStaging::new(dir.path().to_path_buf()).unwrap();
        let session = UploadSessionId(ulid::Ulid(1));
        assert!(staging.write(session, "../x", &mut &b"x"[..]).is_err());
        assert_eq!(staging.write(session, "K1", &mut &b"abc"[..]).unwrap(), 3);
        let mut back = Vec::new();
        staging
            .open(session, "K1")
            .unwrap()
            .read_to_end(&mut back)
            .unwrap();
        assert_eq!(back, b"abc");
        staging.remove_session(session).unwrap();
        assert!(staging.open(session, "K1").is_err());
    }
}
