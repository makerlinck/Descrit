use std::collections::BTreeMap;
use std::io::{Cursor, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

use super::*;

fn sinks() -> FsExports {
    FsExports
}

const TAG: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

/// 目录的列举、本次导出的临时文件的清理、空目录的删除。
#[test]
fn files_temps_and_empty_dirs() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("out");
    let s = sinks();
    let mut sink = s.dir(&root, TAG).unwrap();
    sink.put("10_x/a.txt", 1, &mut "a".as_bytes()).unwrap();
    sink.finish().unwrap();
    // 中断留下的本次与别的导出的临时文件
    fs::write(temp_name(&root.join("10_x/b.txt"), TAG), b"partial").unwrap();
    let other = temp_name(&root.join("10_x/c.txt"), "01ARZ3NDEKTSV4RRFFQ69G5FAW");
    fs::write(&other, b"other").unwrap();
    let mut listed = s.files(&root).unwrap();
    listed.sort();
    assert_eq!(listed.len(), 3, "{listed:?}");
    s.remove_temps(&root, TAG).unwrap();
    let listed = s.files(&root).unwrap();
    assert_eq!(listed.len(), 2, "只删除本次导出的临时文件：{listed:?}");
    assert!(other.exists());
    // 空目录：删除；不为空：不动
    s.remove_empty_dir(&root).unwrap();
    assert!(root.exists());
    let empty = dir.path().join("empty");
    fs::create_dir(&empty).unwrap();
    s.remove_empty_dir(&empty).unwrap();
    assert!(!empty.exists());
    s.remove_empty_dir(&empty).unwrap();
}

#[test]
fn inspect_states_and_paths() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    let s = sinks();
    let (real, state) = s.inspect(&root.join("a/b/c")).unwrap();
    assert_eq!((real, state), (root.join("a/b/c"), DirState::Missing));
    fs::create_dir_all(root.join("empty")).unwrap();
    assert_eq!(s.inspect(&root.join("empty")).unwrap().1, DirState::Empty);
    fs::write(root.join("empty/x"), b"1").unwrap();
    assert_eq!(
        s.inspect(&root.join("empty")).unwrap().1,
        DirState::NotEmpty
    );
    assert_eq!(
        s.inspect(&root.join("empty/x")).unwrap().1,
        DirState::NotDirectory
    );
    // 已存在的部分可以含 ..（解析后判断）；不存在的部分不行
    let (real, _) = s.inspect(&root.join("empty/../new")).unwrap();
    assert_eq!(real, root.join("new"));
    let e = s.inspect(&root.join("missing/../x")).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
    s.create_dir(&root.join("a/b/c")).unwrap();
    assert_eq!(s.inspect(&root.join("a/b/c")).unwrap().1, DirState::Empty);
    // 上级是文件：Unix 报 ENOTDIR、Windows 报找不到路径，两个平台都是无法创建的路径（InvalidInput）
    let e = s.inspect(&root.join("empty/x/sub")).unwrap_err();
    assert_eq!(e.kind(), io::ErrorKind::InvalidInput);
}

/// 找已存在前缀时，查询的路径里不会出现「不存在的分量后面跟 ..」：用一个像 Windows 那样先按词法折叠 `..`
/// 再查找的「文件系统」模拟，`missing/../x` 仍然停在 `missing`（不存在的部分含 `..`，由 inspect 拒绝），
/// 已存在的部分含 `..` 时照常向下（Windows 实测：从整条路径往回找时 `missing\..` 被当成已存在）。
#[test]
fn existing_prefix_never_queries_dotdot_after_a_missing_component() {
    let existing: BTreeSet<PathBuf> = ["/r", "/r/x", "/r/empty"]
        .into_iter()
        .map(PathBuf::from)
        .collect();
    let lexical = |p: &Path| -> io::Result<bool> {
        let mut out = PathBuf::new();
        for c in p.components() {
            match c {
                Component::ParentDir => {
                    out.pop();
                }
                c => out.push(c.as_os_str()),
            }
        }
        Ok(out == Path::new("/") || existing.contains(&out))
    };
    let comps = |s: &'static str| Path::new(s).components().collect::<Vec<_>>();
    // /r/missing 不存在 → 停在 /r（2 个分量：/ 与 r），其后的 missing、..、x 是不存在的部分
    assert_eq!(
        existing_prefix_len(&comps("/r/missing/../x"), lexical).unwrap(),
        2
    );
    // 已存在的 empty 之后的 .. 照常向下：/r/empty/.. 折叠为 /r（存在），/r/empty/../new 折叠为 /r/new（不存在）
    assert_eq!(
        existing_prefix_len(&comps("/r/empty/../new"), lexical).unwrap(),
        4
    );
    assert_eq!(existing_prefix_len(&comps("/r/x"), lexical).unwrap(), 3);
}

/// 符号链接解析后判断（调用方据此检查是否在导出根目录之内）。
#[cfg(unix)]
#[test]
fn inspect_resolves_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dunce::canonicalize(dir.path()).unwrap();
    fs::create_dir_all(root.join("exports")).unwrap();
    fs::create_dir_all(root.join("outside")).unwrap();
    std::os::unix::fs::symlink(root.join("outside"), root.join("exports/link")).unwrap();
    let (real, state) = sinks().inspect(&root.join("exports/link/new")).unwrap();
    assert_eq!((real, state), (root.join("outside/new"), DirState::Missing));
}

/// 目录导出：先写临时名再重命名；同名文件覆盖（续跑）；不留下临时文件；路径只能是普通的相对路径。
#[test]
fn dir_sink_writes_and_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("out");
    let mut sink = sinks().dir(&root, TAG).unwrap();
    sink.put("10_x/a.txt", 3, &mut "abc".as_bytes()).unwrap();
    // 上次中断留下的临时文件与已写完的文件都被覆盖
    fs::write(temp_name(&root.join("10_x/b.txt"), TAG), b"partial").unwrap();
    fs::write(root.join("10_x/a.txt"), b"old").unwrap();
    sink.put("10_x/a.txt", 2, &mut "xy".as_bytes()).unwrap();
    sink.put("10_x/b.txt", 0, &mut "".as_bytes()).unwrap();
    sink.finish().unwrap();
    assert_eq!(fs::read(root.join("10_x/a.txt")).unwrap(), b"xy");
    assert_eq!(fs::read(root.join("10_x/b.txt")).unwrap(), b"");
    let names: Vec<String> = fs::read_dir(root.join("10_x"))
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(names.len(), 2, "{names:?}");
    let mut sink = sinks().dir(&root, TAG).unwrap();
    for bad in ["../x", "a//b", "/abs", "a/./b", "a\\b"] {
        assert!(sink.put(bad, 0, &mut "".as_bytes()).is_err(), "{bad}");
    }
    assert!(
        sink.put("short", 5, &mut "abc".as_bytes()).is_err(),
        "长度不符"
    );
    assert!(!root.join("short").exists() && !temp_name(&root.join("short"), TAG).exists());
}

#[derive(Clone, Default)]
struct Shared(Arc<Mutex<Vec<u8>>>);

impl Write for Shared {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// zip 流可以被标准实现解开：STORE、文件名与内容不变。
#[test]
fn zip_stream_reads_back() {
    let out = Shared::default();
    let mut sink = sinks().zip(Box::new(out.clone()));
    let files = [
        ("10_alice/a.png", b"\x89PNG....".to_vec()),
        ("10_alice/a.txt", "1girl, 雨".as_bytes().to_vec()),
        ("empty.txt", Vec::new()),
    ];
    for (p, b) in &files {
        sink.put(p, b.len() as u64, &mut b.as_slice()).unwrap();
    }
    sink.finish().unwrap();
    let bytes = out.0.lock().unwrap().clone();
    let mut zip = zip::ZipArchive::new(Cursor::new(bytes)).unwrap();
    let mut got = BTreeMap::new();
    for i in 0..zip.len() {
        let mut f = zip.by_index(i).unwrap();
        assert_eq!(f.compression(), CompressionMethod::Stored);
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        got.insert(f.name().unwrap().to_string(), b);
    }
    let want: BTreeMap<String, Vec<u8>> = files
        .iter()
        .map(|(p, b)| (p.to_string(), b.clone()))
        .collect();
    assert_eq!(got, want);
}

/// 稀疏的内存文件：全零的写入只记录长度，读回时为零。用来验证大于 4 GiB 的 zip 而不占用内存与磁盘。
#[derive(Clone, Default)]
struct Sparse(Arc<Mutex<SparseInner>>);

#[derive(Default)]
struct SparseInner {
    len: u64,
    /// 非零的片段：起始偏移 → 字节
    data: BTreeMap<u64, Vec<u8>>,
}

static ZEROS: [u8; 64 * 1024] = [0u8; 64 * 1024];

fn all_zero(buf: &[u8]) -> bool {
    // 切片相等按 memcmp 比较，不随 debug 构建变慢
    buf.chunks(ZEROS.len()).all(|c| c == &ZEROS[..c.len()])
}

impl Write for Sparse {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut s = self.0.lock().unwrap();
        if !all_zero(buf) {
            let at = s.len;
            s.data.insert(at, buf.to_vec());
        }
        s.len += buf.len() as u64;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

struct SparseReader {
    inner: Arc<Mutex<SparseInner>>,
    pos: u64,
}

impl Read for SparseReader {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let s = self.inner.lock().unwrap();
        if self.pos >= s.len {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(s.len - self.pos) as usize;
        let out = &mut buf[..n];
        out.fill(0);
        let end = self.pos + n as u64;
        // 与 [pos, end) 相交的非零片段
        let first = s
            .data
            .range(..=self.pos)
            .next_back()
            .map(|(k, _)| *k)
            .unwrap_or(0);
        for (&start, bytes) in s.data.range(first..end) {
            let stop = start + bytes.len() as u64;
            if stop <= self.pos {
                continue;
            }
            let from = start.max(self.pos);
            let to = stop.min(end);
            out[(from - self.pos) as usize..(to - self.pos) as usize]
                .copy_from_slice(&bytes[(from - start) as usize..(to - start) as usize]);
        }
        self.pos = end;
        Ok(n)
    }
}

impl Seek for SparseReader {
    fn seek(&mut self, to: SeekFrom) -> io::Result<u64> {
        let len = self.inner.lock().unwrap().len as i64;
        let pos = match to {
            SeekFrom::Start(p) => p as i64,
            SeekFrom::End(d) => len + d,
            SeekFrom::Current(d) => self.pos as i64 + d,
        };
        if pos < 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "seek before start",
            ));
        }
        self.pos = pos as u64;
        Ok(self.pos)
    }
}

/// 一个全零的读取端（`len` 字节）。
struct Zeros(u64);

impl Read for Zeros {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = (buf.len() as u64).min(self.0) as usize;
        buf[..n].fill(0);
        self.0 -= n as u64;
        Ok(n)
    }
}

/// ZIP64：一个大于 4 GiB 的文件（该项用 ZIP64），之后的文件偏移超过 4 GiB（中央目录用 ZIP64）；用标准实现读回，
/// 大小、CRC 与后面的小文件都正确。数据是合成的全零，写进稀疏的内存文件。
#[test]
fn zip64_beyond_4_gib() {
    let big = (u32::MAX as u64) + 4096;
    let out = Sparse::default();
    let mut sink = sinks().zip(Box::new(out.clone()));
    sink.put("big.png", big, &mut Zeros(big)).unwrap();
    sink.put("after.txt", 5, &mut "hello".as_bytes()).unwrap();
    sink.finish().unwrap();
    let reader = SparseReader {
        inner: out.0.clone(),
        pos: 0,
    };
    let total = out.0.lock().unwrap().len;
    assert!(total > big, "{total}");
    let mut zip = zip::ZipArchive::new(reader).unwrap();
    assert_eq!(zip.len(), 2);
    {
        let mut f = zip.by_name("big.png").unwrap();
        assert_eq!(f.size(), big);
        // 读完整个文件：读取端在结尾核对 CRC
        let n = io::copy(&mut f, &mut io::sink()).unwrap();
        assert_eq!(n, big);
    }
    let mut f = zip.by_name("after.txt").unwrap();
    let mut s = String::new();
    f.read_to_string(&mut s).unwrap();
    assert_eq!(s, "hello");
    drop(f);
    // 另一个独立实现（Python 的 zipfile）读回：写成磁盘上的稀疏文件（全零的部分是空洞）；没有 python3 时跳过
    python_reads_back(&out.0.lock().unwrap(), big);
}

/// 用 Python 的 zipfile 读回稀疏的 zip：两项的名称与大小、读完大文件（zipfile 在结尾核对 CRC）、小文件的内容。
fn python_reads_back(zip: &SparseInner, big: u64) {
    let python = ["python3", "python"].into_iter().find(|p| {
        std::process::Command::new(p)
            .arg("--version")
            .output()
            .is_ok_and(|o| o.status.success())
    });
    let Some(python) = python else {
        println!("python3 is not available; skipped the zipfile check");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("big.zip");
    {
        let mut file = fs::File::create(&path).unwrap();
        file.set_len(zip.len).unwrap();
        for (at, bytes) in &zip.data {
            file.seek(SeekFrom::Start(*at)).unwrap();
            file.write_all(bytes).unwrap();
        }
    }
    let script = r#"
import sys, zipfile
z = zipfile.ZipFile(sys.argv[1])
names = [(i.filename, i.file_size, i.compress_type) for i in z.infolist()]
assert names == [("big.png", int(sys.argv[2]), zipfile.ZIP_STORED), ("after.txt", 5, zipfile.ZIP_STORED)], names
with z.open("big.png") as f:
    n = 0
    while True:
        b = f.read(1 << 24)
        if not b:
            break
        n += len(b)
assert n == int(sys.argv[2]), n
assert z.read("after.txt") == b"hello"
print("ok")
"#;
    let out = std::process::Command::new(python)
        .args(["-I", "-c", script])
        .arg(&path)
        .arg(big.to_string())
        .output()
        .unwrap();
    assert!(
        out.status.success() && String::from_utf8_lossy(&out.stdout).trim() == "ok",
        "zipfile: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}

/// 导出的吞吐（B11 ⑦ 的服务端部分，不经网络）：同一批文件分别写成目录（临时文件后改名）、写成 zip 文件、写成 zip 流
/// 丢弃，与 `cp -r` 比较。忽略的测试，用 release 运行：
/// `DESCRIT_EXPORT_BENCH_DIR=<磁盘上的空目录> cargo test --release -p descrit-export export_throughput -- --ignored --nocapture`
/// （默认 1 万个 100 KiB 的文件，`DESCRIT_EXPORT_BENCH_FILES` / `DESCRIT_EXPORT_BENCH_KB` 可改；需要约 3 倍的磁盘空间，结束时删除）。
#[test]
#[ignore]
fn export_throughput() {
    use std::time::Instant;
    let Some(base) = std::env::var_os("DESCRIT_EXPORT_BENCH_DIR") else {
        println!("DESCRIT_EXPORT_BENCH_DIR is not set; skipped");
        return;
    };
    let env = |k: &str, d: usize| {
        std::env::var(k)
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(d)
    };
    let (files, kb) = (
        env("DESCRIT_EXPORT_BENCH_FILES", 10_000),
        env("DESCRIT_EXPORT_BENCH_KB", 100),
    );
    let base = PathBuf::from(base).join(format!("export-bench-{}", std::process::id()));
    let src = base.join("src");
    fs::create_dir_all(&src).unwrap();
    let body: Vec<u8> = (0..kb * 1024).map(|i| (i * 31 % 251) as u8).collect();
    for i in 0..files {
        fs::write(src.join(format!("{i:06}.png")), &body).unwrap();
    }
    let bytes = (files * kb * 1024) as f64;
    let mbps = |d: std::time::Duration| bytes / 1e6 / d.as_secs_f64();
    let feed = |sink: &mut dyn ExportSink| {
        for i in 0..files {
            let name = format!("{i:06}.png");
            let mut f = fs::File::open(src.join(&name)).unwrap();
            let len = f.metadata().unwrap().len();
            sink.put(&format!("10_x/{name}"), len, &mut f).unwrap();
            sink.put(&format!("10_x/{i:06}.txt"), 5, &mut "1girl".as_bytes())
                .unwrap();
        }
    };
    let t = Instant::now();
    let mut dir = sinks().dir(&base.join("dir"), TAG).unwrap();
    feed(dir.as_mut());
    dir.finish().unwrap();
    let dir_time = t.elapsed();
    let t = Instant::now();
    let out = fs::File::create(base.join("out.zip")).unwrap();
    let mut zip = sinks().zip(Box::new(io::BufWriter::new(out)));
    feed(zip.as_mut());
    zip.finish().unwrap();
    let zip_file_time = t.elapsed();
    let t = Instant::now();
    let mut zip = sinks().zip(Box::new(io::sink()));
    feed(zip.as_mut());
    zip.finish().unwrap();
    let zip_sink_time = t.elapsed();
    let t = Instant::now();
    let st = std::process::Command::new("cp")
        .arg("-r")
        .arg(&src)
        .arg(base.join("cp"))
        .status()
        .unwrap();
    assert!(st.success());
    let cp_time = t.elapsed();
    // 落盘的复制：目录导出在每一步写完时落盘（评审第 9 条），只与同样落盘的复制可比
    let t = Instant::now();
    let st = std::process::Command::new("cp")
        .arg("-r")
        .arg(&src)
        .arg(base.join("cp-sync"))
        .status()
        .unwrap();
    assert!(st.success());
    durable(&base.join("cp-sync"));
    let cp_sync_time = t.elapsed();
    println!(
        "cp -r && sync：{:.2} s（{:.0} MB/s）",
        cp_sync_time.as_secs_f64(),
        mbps(cp_sync_time)
    );
    println!(
        "{files} 个 {kb} KiB 的文件（{:.0} MB）：目录 {:.2} s（{:.0} MB/s）；zip 文件 {:.2} s（{:.0} MB/s）；zip 流丢弃 {:.2} s（{:.0} MB/s）；cp -r {:.2} s（{:.0} MB/s）",
        bytes / 1e6,
        dir_time.as_secs_f64(),
        mbps(dir_time),
        zip_file_time.as_secs_f64(),
        mbps(zip_file_time),
        zip_sink_time.as_secs_f64(),
        mbps(zip_sink_time),
        cp_time.as_secs_f64(),
        mbps(cp_time)
    );
    fs::remove_dir_all(&base).unwrap();
}

/// 把复制的结果落盘：`sync -f`（只同步这个文件系统；不支持时退回 `sync`）。
fn durable(dir: &Path) {
    let ok = std::process::Command::new("sync")
        .arg("-f")
        .arg(dir)
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        assert!(
            std::process::Command::new("sync")
                .status()
                .unwrap()
                .success()
        );
    }
}

/// zip 流中止（N4）：一项写到一半失败之后不再写入任何东西，没有调用 `finish` 就丢弃时也不补写中央目录与结尾记录，
/// 收到的字节不是一个完整的压缩包；中止之后的写入与 `finish` 都被拒绝。
#[test]
fn aborted_zip_streams_never_end_the_archive() {
    let end_record = b"PK\x05\x06";
    let has_end = |b: &[u8]| b.windows(4).any(|w| w == end_record);
    // 写入失败（长度不符）之后
    let out = Shared::default();
    let mut sink = sinks().zip(Box::new(out.clone()));
    sink.put("a.txt", 2, &mut "ab".as_bytes()).unwrap();
    assert!(sink.put("b.txt", 9, &mut "short".as_bytes()).is_err());
    assert!(
        sink.put("c.txt", 1, &mut "c".as_bytes()).is_err(),
        "中止后拒绝写入"
    );
    assert!(sink.finish().is_err(), "中止后拒绝 finish");
    let bytes = out.0.lock().unwrap().clone();
    assert!(!has_end(&bytes), "没有结尾记录");
    assert!(zip::ZipArchive::new(Cursor::new(bytes)).is_err());
    // 没有调用 finish 就丢弃
    let out = Shared::default();
    let mut sink = sinks().zip(Box::new(out.clone()));
    sink.put("a.txt", 2, &mut "ab".as_bytes()).unwrap();
    drop(sink);
    let bytes = out.0.lock().unwrap().clone();
    assert!(!has_end(&bytes));
    assert!(zip::ZipArchive::new(Cursor::new(bytes)).is_err());
    // 正常结束时有结尾记录
    let out = Shared::default();
    let mut sink = sinks().zip(Box::new(out.clone()));
    sink.put("a.txt", 2, &mut "ab".as_bytes()).unwrap();
    sink.finish().unwrap();
    assert!(has_end(&out.0.lock().unwrap()));
}

/// 临时名处预先放好的符号链接不被跟随（N5）：以 create_new 新建临时文件，链接指向的文件不变。
#[cfg(unix)]
#[test]
fn temp_files_never_follow_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().join("out");
    let victim = dir.path().join("victim.txt");
    fs::write(&victim, b"keep me").unwrap();
    fs::create_dir_all(root.join("10_x")).unwrap();
    std::os::unix::fs::symlink(&victim, temp_name(&root.join("10_x/a.txt"), TAG)).unwrap();
    let mut sink = sinks().dir(&root, TAG).unwrap();
    sink.put("10_x/a.txt", 3, &mut "new".as_bytes()).unwrap();
    sink.finish().unwrap();
    assert_eq!(fs::read(&victim).unwrap(), b"keep me");
    assert_eq!(fs::read(root.join("10_x/a.txt")).unwrap(), b"new");
    assert!(
        !fs::symlink_metadata(root.join("10_x/a.txt"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
}
