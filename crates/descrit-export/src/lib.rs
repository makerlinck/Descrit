//! 导出适配器（plans/M3-datasets.md §3.1、§3.4.10）：实现 app 的 `ExportSinks` 端口。
//!
//! - 服务器目录：每个文件先写同目录下的临时名（`.<文件名>.<导出 ID>.part`）；一步写完时（`finish`）并行落盘
//!   （fsync）、再重命名，已存在的同名文件被覆盖（续跑时上次写到一半的临时文件同样被覆盖），最后把涉及的目录落盘；
//!   不用硬链接（I5：编辑导出的文件不能改动 CAS）；
//! - zip 流：逐个文件写进不可回退的输出（STORE，不压缩；文件大于 4 GiB 时该项用 ZIP64，归档的偏移超过 4 GiB 时中央
//!   目录用 ZIP64），不在服务器上落盘。修改时间固定为 1980-01-01（同样的产物得到同样的字节）。
//!
//! 导出布局（写哪些文件）是 domain 的纯函数，这里只负责把文件写到目录或 zip 流。

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use descrit_app::{DirState, ExportSink, ExportSinks};
use zip::CompressionMethod;
use zip::write::{SimpleFileOptions, StreamWriter, ZipWriter};

/// 从根开始逐个分量向下，找最深的已存在前缀的分量数。每次查询的路径都是「已确认存在的前缀 + 一个新分量」，
/// 不会出现「不存在的分量后面跟 `..`」：Windows 在文件系统之前按词法折叠 `missing\..`，从整条路径往回找会把
/// `missing\..` 当成已存在（Unix 上则是 NotFound），两个平台对「不存在的部分含 `..`」的判断就不同了。
fn existing_prefix_len(
    comps: &[Component<'_>],
    exists: impl Fn(&Path) -> io::Result<bool>,
) -> io::Result<usize> {
    let mut k = 0;
    while k < comps.len() {
        let prefix: PathBuf = comps[..=k].iter().collect();
        if !exists(&prefix)? {
            break;
        }
        k += 1;
    }
    Ok(k)
}

/// 路径本身（不跟随符号链接）是否存在。上级是文件时 Unix 报 ENOTDIR、Windows 报找不到路径，都按不存在处理，
/// 由 `inspect` 统一判为无法创建的路径（InvalidInput）。
fn lstat_exists(p: &Path) -> io::Result<bool> {
    match fs::symlink_metadata(p) {
        Ok(_) => Ok(true),
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
            ) =>
        {
            Ok(false)
        }
        Err(e) => Err(e),
    }
}

/// 写到服务器目录与 zip 流的导出端口。
#[derive(Clone, Copy, Debug, Default)]
pub struct FsExports;

impl ExportSinks for FsExports {
    fn inspect(&self, path: &Path) -> io::Result<(PathBuf, DirState)> {
        let comps: Vec<Component<'_>> = path.components().collect();
        // 最深的已存在的上级目录（含自身）
        let k = existing_prefix_len(&comps, lstat_exists)?;
        if k == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path has no existing ancestor",
            ));
        }
        let rest: Vec<OsString> = comps[k..]
            .iter()
            .map(|c| match c {
                Component::Normal(n) => Ok(n.to_os_string()),
                _ => Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "the part of the path that does not exist must not contain . or ..",
                )),
            })
            .collect::<io::Result<_>>()?;
        let existing: PathBuf = comps[..k].iter().collect();
        let mut real = dunce::canonicalize(&existing).map_err(|e| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("cannot resolve {}: {e}", existing.display()),
            )
        })?;
        if !rest.is_empty() {
            // 已存在的最深一级不是目录（如 `<根>/file.txt/sub`）：这个路径无法创建，两个平台都是 InvalidInput
            if !fs::metadata(&real)?.is_dir() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    format!("{} is not a directory", real.display()),
                ));
            }
            real.extend(rest);
            return Ok((real, DirState::Missing));
        }
        let state = if !fs::metadata(&real)?.is_dir() {
            DirState::NotDirectory
        } else if fs::read_dir(&real)?.next().is_some() {
            DirState::NotEmpty
        } else {
            DirState::Empty
        };
        Ok((real, state))
    }

    /// 连同中间目录创建，再把新建的各级目录在上级中的目录项落盘（导出目录本身的创建在提交导出记录之前持久）。
    fn create_dir(&self, path: &Path) -> io::Result<()> {
        let mut existing = path;
        while !existing.exists() {
            match existing.parent() {
                Some(p) => existing = p,
                None => break,
            }
        }
        let existing = existing.to_path_buf();
        fs::create_dir_all(path)?;
        let mut cur = path.parent();
        while let Some(dir) = cur {
            sync_dir(dir)?;
            if dir == existing {
                break;
            }
            cur = dir.parent();
        }
        Ok(())
    }

    fn remove_empty_dir(&self, path: &Path) -> io::Result<()> {
        match fs::read_dir(path) {
            Ok(mut entries) => {
                if entries.next().is_none() {
                    fs::remove_dir(path)
                } else {
                    Ok(())
                }
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(e),
        }
    }

    fn dir(&self, root: &Path, tag: &str) -> io::Result<Box<dyn ExportSink>> {
        fs::create_dir_all(root)?;
        Ok(Box::new(DirSink {
            root: root.to_path_buf(),
            tag: tag.to_string(),
            dirs: BTreeSet::new(),
            pending: Default::default(),
        }))
    }

    fn files(&self, root: &Path) -> io::Result<Vec<String>> {
        let mut out = Vec::new();
        let mut stack = vec![(root.to_path_buf(), String::new())];
        while let Some((dir, prefix)) = stack.pop() {
            for entry in fs::read_dir(&dir)? {
                let entry = entry?;
                let name = entry.file_name().to_string_lossy().into_owned();
                let rel = if prefix.is_empty() {
                    name
                } else {
                    format!("{prefix}/{name}")
                };
                // 不跟随符号链接：符号链接（指向目录的也一样）作为一个条目列出
                if entry.file_type()?.is_dir() {
                    stack.push((entry.path(), rel));
                } else {
                    out.push(rel);
                }
            }
        }
        out.sort();
        Ok(out)
    }

    fn remove_temps(&self, root: &Path, tag: &str) -> io::Result<()> {
        for rel in self.files(root)? {
            if descrit_domain::is_temp_file_of(&rel, tag) {
                match fs::remove_file(root.join(&rel)) {
                    Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
                    _ => {}
                }
            }
        }
        Ok(())
    }

    fn zip(&self, out: Box<dyn Write + Send>) -> Box<dyn ExportSink> {
        let open = Arc::new(AtomicBool::new(true));
        Box::new(ZipSink {
            zip: Some(ZipWriter::new_stream(Gate {
                inner: out,
                open: open.clone(),
            })),
            open,
            buf: vec![0; 256 * 1024],
        })
    }
}

/// 相对路径（以 `/` 分隔）的每一段必须是普通的名称。
fn relative(path: &str) -> io::Result<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.split('/') {
        if part.is_empty() || part == "." || part == ".." || part.contains('\\') {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("invalid export path {path:?}"),
            ));
        }
        out.push(part);
    }
    Ok(out)
}

/// 临时文件名：同目录下的 `.<文件名>.<tag>.part`（同一导出中同一个文件的临时名固定，续跑时覆盖上次写到一半的；
/// 不同导出的不同）。
pub fn temp_name(target: &Path, tag: &str) -> PathBuf {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(descrit_domain::temp_file_name(&name, tag))
}

/// 把目录落盘（Unix：目录项的创建与重命名在 fsync 目录之后才持久）。Windows 上打开目录需要额外的标志，NTFS 的
/// 元数据由日志保证，不做。
fn sync_dir(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        fs::File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        let _ = dir;
        Ok(())
    }
}

struct DirSink {
    root: PathBuf,
    tag: String,
    /// 本次写入涉及的目录（`finish` 时落盘）
    dirs: BTreeSet<PathBuf>,
    /// 写完、还没有改名的文件：目标 → 临时文件（`finish` 时先并行落盘再改名）
    pending: std::collections::BTreeMap<PathBuf, PathBuf>,
}

/// 并行落盘的线程数：逐个 fsync 时每个文件都要等一次日志提交（1 万个 100 KiB 的文件约 90 MB/s），并发的 fsync 由
/// 文件系统合并提交。
const SYNC_WORKERS: usize = 16;

fn sync_files(paths: &[&PathBuf]) -> io::Result<()> {
    if paths.is_empty() {
        return Ok(());
    }
    let chunk = paths.len().div_ceil(SYNC_WORKERS);
    std::thread::scope(|scope| {
        let workers: Vec<_> = paths
            .chunks(chunk)
            .map(|part| {
                scope.spawn(move || -> io::Result<()> {
                    for p in part {
                        // 写权限打开：Windows 的 FlushFileBuffers 需要
                        fs::OpenOptions::new().write(true).open(p)?.sync_all()?;
                    }
                    Ok(())
                })
            })
            .collect();
        for w in workers {
            w.join()
                .map_err(|_| io::Error::other("fsync worker panicked"))??;
        }
        Ok(())
    })
}

impl ExportSink for DirSink {
    fn put(&mut self, path: &str, len: u64, body: &mut dyn Read) -> io::Result<()> {
        let target = self.root.join(relative(path)?);
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
            self.dirs.insert(parent.to_path_buf());
        }
        let temp = temp_name(&target, &self.tag);
        // 上次写到一半的临时文件先删除（删除的是目录项本身，符号链接不被跟随），再以 create_new（O_EXCL）新建：
        // 临时名处预先放好的符号链接不会被跟随着写到别处（N5）
        match fs::remove_file(&temp) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
        let written = (|| {
            let file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp)?;
            let mut out = BufWriter::with_capacity(256 * 1024, file);
            let n = io::copy(body, &mut out)?;
            out.flush()?;
            Ok::<u64, io::Error>(n)
        })();
        let written = match written {
            Ok(n) => n,
            Err(e) => {
                let _ = fs::remove_file(&temp);
                return Err(e);
            }
        };
        if written != len {
            let _ = fs::remove_file(&temp);
            return Err(io::Error::other(format!(
                "{path}: expected {len} bytes, read {written}"
            )));
        }
        self.pending.insert(target, temp);
        Ok(())
    }

    /// 写完的文件先落盘、再改名（断电后不会留下名字正确、内容不完整的文件，评审第 9 条），然后把涉及的目录（与它们到
    /// 导出目录之间的上级）落盘：调用方在记录这一步的结果之前调用。
    fn finish(self: Box<Self>) -> io::Result<()> {
        let temps: Vec<&PathBuf> = self.pending.values().collect();
        sync_files(&temps)?;
        for (target, temp) in &self.pending {
            // 重命名覆盖已存在的同名文件（Unix 的 rename(2)、Windows 的 MoveFileExW + REPLACE_EXISTING）
            fs::rename(temp, target)?;
        }
        let mut dirs = self.dirs.clone();
        for d in &self.dirs {
            let mut cur = d.parent();
            while let Some(p) = cur {
                if !p.starts_with(&self.root) {
                    break;
                }
                dirs.insert(p.to_path_buf());
                cur = p.parent();
            }
        }
        dirs.insert(self.root.clone());
        for d in dirs.iter().rev() {
            sync_dir(d)?;
        }
        Ok(())
    }
}

/// 超过它的文件用 ZIP64 的本地头（流式写入时大小在写完之后才写进数据描述符，所以要事先决定）。
const ZIP64_FILE_THRESHOLD: u64 = u32::MAX as u64;

/// zip 流的输出口：中止之后（某次写入失败，或者没有调用 `finish` 就丢弃）的一切写入都被丢弃。zip 在 drop 时会补写
/// 中央目录与结尾记录；被丢弃，客户端就不会收到一个结构完整、内容却不全的压缩包（N4），也不会因为写不进去而在
/// stderr 打印「failed to finalize」（客户端断开时）。
struct Gate {
    inner: Box<dyn Write + Send>,
    open: Arc<AtomicBool>,
}

impl Write for Gate {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.open.load(Ordering::Relaxed) {
            self.inner.write(buf)
        } else {
            Ok(buf.len())
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        if self.open.load(Ordering::Relaxed) {
            self.inner.flush()
        } else {
            Ok(())
        }
    }
}

struct ZipSink {
    zip: Option<ZipWriter<StreamWriter<Gate>>>,
    /// 输出口是否仍然打开（中止后为 false）
    open: Arc<AtomicBool>,
    /// 读文件用的缓冲区（整个 zip 流共用一个：每个文件分配并清零 256 KiB 在 1 万个文件时就是 2.5 GB 的写内存）
    buf: Vec<u8>,
}

fn zip_err(e: zip::result::ZipError) -> io::Error {
    match e {
        zip::result::ZipError::Io(e) => e,
        other => io::Error::other(other.to_string()),
    }
}

impl ZipSink {
    fn abort(&self) {
        self.open.store(false, Ordering::Relaxed);
    }
}

impl Drop for ZipSink {
    /// 没有调用 `finish` 就丢弃（中途出错）：关闭输出口，zip 在 drop 时补写的结尾被丢弃。
    fn drop(&mut self) {
        if self.zip.is_some() {
            self.abort();
        }
    }
}

impl ExportSink for ZipSink {
    fn put(&mut self, path: &str, len: u64, body: &mut dyn Read) -> io::Result<()> {
        if !self.open.load(Ordering::Relaxed) {
            return Err(io::Error::other("the zip stream was aborted"));
        }
        let result = self.put_inner(path, len, body);
        if result.is_err() {
            // 一项写了一半：之后不再写入任何东西（包括结尾），压缩包不会看似完整
            self.abort();
        }
        result
    }

    fn finish(mut self: Box<Self>) -> io::Result<()> {
        if !self.open.load(Ordering::Relaxed) {
            return Err(io::Error::other("the zip stream was aborted"));
        }
        if let Some(zip) = self.zip.take() {
            let result = zip
                .finish()
                .map_err(zip_err)
                .and_then(|mut out| out.flush());
            if result.is_err() {
                self.abort();
            }
            result?;
        }
        Ok(())
    }
}

impl ZipSink {
    fn put_inner(&mut self, path: &str, len: u64, body: &mut dyn Read) -> io::Result<()> {
        relative(path)?;
        let zip = self
            .zip
            .as_mut()
            .ok_or_else(|| io::Error::other("zip stream already finished"))?;
        let options = SimpleFileOptions::default()
            .compression_method(CompressionMethod::Stored)
            .large_file(len >= ZIP64_FILE_THRESHOLD)
            .unix_permissions(0o644);
        zip.start_file(path, options).map_err(zip_err)?;
        let buf = &mut self.buf;
        let mut written = 0u64;
        loop {
            let n = match body.read(buf) {
                Ok(0) => break,
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            };
            zip.write_all(&buf[..n])?;
            written += n as u64;
        }
        if written != len {
            return Err(io::Error::other(format!(
                "{path}: expected {len} bytes, read {written}"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests;
