//! 模型目录内的文件：相对路径校验、限定在模型目录内的打开（同一性校验）、文件戳（大小 + 修改时间）。

use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// 文件戳：用于判断文件是否变化（重新扫描时保留会话、sha256 缓存）。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct Stamp {
    pub size: u64,
    pub modified: Option<SystemTime>,
}

impl Stamp {
    pub fn of(meta: &fs::Metadata) -> Self {
        Self {
            size: meta.len(),
            modified: meta.modified().ok(),
        }
    }
}

/// 当前磁盘上的文件戳（跟随符号链接）；不存在或不是普通文件时为 None。
pub(crate) fn stamp_at(path: &Path) -> Option<Stamp> {
    fs::metadata(path)
        .ok()
        .filter(fs::Metadata::is_file)
        .map(|m| Stamp::of(&m))
}

/// 解析符号链接后的绝对路径；Windows 上尽量不带 `\\?\` 前缀（与 descrit-store 一致）。
pub(crate) fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    dunce::canonicalize(path)
}

/// manifest 中的文件路径：相对路径，以 `/` 分隔；每一段非空，不是 `.` 或 `..`，不含 `\`、`:` 与 NUL。
/// 这样的路径在各平台上含义相同，也不会越出模型目录（符号链接另由 `open_in` 检查）。
pub(crate) fn relative_path(raw: &str) -> Result<PathBuf, String> {
    if raw.is_empty() {
        return Err("path must not be empty".into());
    }
    let mut out = PathBuf::new();
    for seg in raw.split('/') {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(format!(
                "path {raw:?} must be relative, use '/' between non-empty segments and contain no '.' or '..' segments"
            ));
        }
        if seg.contains(['\\', ':', '\0']) {
            return Err(format!(
                "path {raw:?} must not contain '\\', ':' or NUL characters"
            ));
        }
        out.push(seg);
    }
    Ok(out)
}

/// 打开文件时的错误：文件不存在（`files_missing`）、文件被拒绝（不是普通文件，或解析到模型目录之外，
/// 例如指向目录外的符号链接：`file_rejected`）与其它 IO 错误分开。
#[derive(Debug, thiserror::Error)]
pub(crate) enum OpenError {
    #[error("{0}")]
    Missing(String),
    #[error("{0}")]
    Rejected(String),
    #[error("{0}")]
    Io(String),
}

impl OpenError {
    pub fn message(&self) -> &str {
        match self {
            Self::Missing(m) | Self::Rejected(m) | Self::Io(m) => m,
        }
    }
}

/// 解析 `dir/rel` 的真实路径，并确认它是模型目录（已规范化）中的普通文件。不打开文件。
pub(crate) fn resolve_in(dir: &Path, rel: &Path) -> Result<PathBuf, OpenError> {
    let path = dir.join(rel);
    let real = match canonicalize(&path) {
        Ok(p) => p,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(OpenError::Missing(format!(
                "{} does not exist",
                path.display()
            )));
        }
        Err(e) => return Err(OpenError::Io(format!("{}: {e}", path.display()))),
    };
    // 安全：不经由链接读取模型目录之外的文件（模型文件必须是真实文件或硬链接）
    if !real.starts_with(dir) {
        return Err(OpenError::Rejected(format!(
            "{} resolves outside the model directory ({}); model files must be real files or hard links",
            path.display(),
            real.display()
        )));
    }
    match fs::metadata(&real) {
        Ok(m) if m.is_file() => Ok(real),
        Ok(_) => Err(OpenError::Rejected(format!(
            "{} is not a regular file",
            path.display()
        ))),
        Err(e) => Err(OpenError::Io(format!("{}: {e}", path.display()))),
    }
}

/// 打开模型目录中的文件（同 descrit-store 的 `FsFiles::open`）：先打开，再解析真实路径，确认它仍在模型目录内，
/// 且该路径上的文件就是打开的那个。路径在两步之间被替换（例如换成指向目录外的符号链接）时拒绝。
pub(crate) fn open_in(dir: &Path, rel: &Path) -> Result<(File, PathBuf, Stamp), OpenError> {
    let path = dir.join(rel);
    let file = match File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            return Err(OpenError::Missing(format!(
                "{} does not exist",
                path.display()
            )));
        }
        Err(e) => return Err(OpenError::Io(format!("{}: {e}", path.display()))),
    };
    let real = resolve_in(dir, rel)?;
    match same_file(&file, &real) {
        Ok(true) => {}
        Ok(false) => {
            return Err(OpenError::Io(format!(
                "{} was replaced while being opened",
                path.display()
            )));
        }
        Err(e) => return Err(OpenError::Io(format!("{}: {e}", path.display()))),
    }
    let meta = file
        .metadata()
        .map_err(|e| OpenError::Io(format!("{}: {e}", path.display())))?;
    Ok((file, real, Stamp::of(&meta)))
}

/// 读取模型目录中的小文件（manifest、标签表），超过 `limit` 字节时报错。
pub(crate) fn read_in(dir: &Path, rel: &Path, limit: u64) -> Result<(Vec<u8>, Stamp), OpenError> {
    let (file, real, stamp) = open_in(dir, rel)?;
    if stamp.size > limit {
        return Err(OpenError::Io(format!(
            "{} is larger than {limit} bytes",
            real.display()
        )));
    }
    let mut buf = Vec::with_capacity(stamp.size as usize);
    file.take(limit + 1)
        .read_to_end(&mut buf)
        .map_err(|e| OpenError::Io(format!("{}: {e}", real.display())))?;
    if buf.len() as u64 > limit {
        return Err(OpenError::Io(format!(
            "{} is larger than {limit} bytes",
            real.display()
        )));
    }
    Ok((buf, stamp))
}

/// 打开的文件与 `path`（已解析符号链接）是否同一个文件。
#[cfg(unix)]
fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    use std::os::unix::fs::MetadataExt;
    let (opened, at_path) = (file.metadata()?, fs::symlink_metadata(path)?);
    Ok((opened.dev(), opened.ino()) == (at_path.dev(), at_path.ino()))
}

/// Windows：比较卷序列号与文件索引（same-file 经 GetFileInformationByHandle 读取）。
#[cfg(windows)]
fn same_file(file: &File, path: &Path) -> io::Result<bool> {
    let opened = same_file::Handle::from_file(file.try_clone()?)?;
    Ok(opened == same_file::Handle::from_path(path)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths() {
        assert_eq!(
            relative_path("model.onnx").unwrap(),
            PathBuf::from("model.onnx")
        );
        assert_eq!(
            relative_path("sub/tags.csv").unwrap(),
            Path::new("sub").join("tags.csv")
        );
        for bad in [
            "",
            "/abs/model.onnx",
            "../model.onnx",
            "a/../b",
            "./model.onnx",
            "a//b",
            "a/",
            "C:/model.onnx",
            "C:model.onnx",
            "a\\b",
            "model.onnx:stream",
            "a\0b",
        ] {
            assert!(relative_path(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn open_checks_root_and_identity() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = canonicalize(tmp.path()).unwrap();
        fs::write(dir.join("a.txt"), b"hello").unwrap();
        fs::create_dir(dir.join("sub")).unwrap();
        let (bytes, stamp) = read_in(&dir, Path::new("a.txt"), 100).unwrap();
        assert_eq!(bytes, b"hello");
        assert_eq!(stamp.size, 5);
        assert_eq!(stamp_at(&dir.join("a.txt")), Some(stamp));
        assert!(matches!(
            read_in(&dir, Path::new("a.txt"), 4),
            Err(OpenError::Io(_))
        ));
        assert!(matches!(
            open_in(&dir, Path::new("missing.txt")),
            Err(OpenError::Missing(_))
        ));
        assert!(matches!(
            resolve_in(&dir, Path::new("sub")),
            Err(OpenError::Rejected(m)) if m.contains("not a regular file")
        ));
        assert_eq!(stamp_at(&dir.join("sub")), None);
    }

    /// 同一性校验（各平台都运行）：打开文件 A 之后把 B 重命名到 A 的路径上，打开的句柄与该路径不再是同一个文件。
    #[test]
    fn identity_check_detects_replacement() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = canonicalize(tmp.path()).unwrap();
        let path = dir.join("model.onnx");
        fs::write(&path, b"original").unwrap();
        let opened = File::open(&path).unwrap();
        assert!(same_file(&opened, &path).unwrap());
        fs::write(dir.join("other"), b"replacement").unwrap();
        fs::rename(dir.join("other"), &path).unwrap();
        assert!(!same_file(&opened, &path).unwrap());
    }

    #[test]
    fn symlinks_must_stay_inside_the_model_directory() {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        let dir = root.join("model");
        fs::create_dir(&dir).unwrap();
        fs::write(root.join("outside.csv"), b"x").unwrap();
        fs::write(dir.join("real.csv"), b"y").unwrap();
        if !crate::test_util::try_symlink(&root.join("outside.csv"), &dir.join("escape.csv"))
            || !crate::test_util::try_symlink(&dir.join("real.csv"), &dir.join("inside.csv"))
        {
            return;
        }
        assert!(matches!(
            open_in(&dir, Path::new("escape.csv")),
            Err(OpenError::Rejected(m)) if m.contains("outside")
        ));
        let (_, real, _) = open_in(&dir, Path::new("inside.csv")).unwrap();
        assert_eq!(real, dir.join("real.csv"));
    }
}
