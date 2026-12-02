//! 自动获取的测试：本地 HTTP 测试服务器提供测试用的包（结构同 nupkg 的 zip）与模型文件，清单在测试中构造，
//! 不访问外网。文件系统操作可以换成模拟 Windows 语义的实现（重命名不能替换已有的路径，锁定的文件不能删除）。

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use descrit_app::{
    CatalogState, FetchError, FetchObserver, FetchRequest, ManifestSource, Models, RuntimeOrigin,
};
use descrit_domain::JobId;
use descrit_net::testing::{Route, TestOptions, TestServer};
use descrit_net::{Client, NetConfig, ProxySetting};
use sha2::{Digest, Sha256, Sha512};

use crate::catalog::{Catalog, FileSpec, ModelSpec, RuntimeSpec};
use crate::fetch::{Fs, MODEL_STAGING, RUNTIME_STAGING, StdFs, base64};
use crate::files::canonicalize;
use crate::manifest::ModelSpec as Manifest;
use crate::runtime::RUNTIME_LIBRARY_NAME;
use crate::tags::hex;
use crate::{MlConfig, OrtModels};

const RUNTIME: &str = "onnxruntime-cpu";
const MODEL: &str = "wd-test-tagger";
const PACKAGE_PATH: &str = "microsoft.ml.onnxruntime/9.9.9/microsoft.ml.onnxruntime.9.9.9.nupkg";
const PACKAGE_FILE: &str = "microsoft.ml.onnxruntime.9.9.9.nupkg";
const REVISION: &str = "0123456789abcdef0123456789abcdef01234567";
const TAGS: &str = "tag_id,name,category,count\n9999,general,9,1\n9998,sensitive,9,1\n9997,questionable,9,1\n9996,explicit,9,1\n1,1girl,0,5\n2,alice,4,3\n";

fn job(n: u32) -> JobId {
    JobId::parse(&format!("01HZY{n:021}")).unwrap()
}

/// 确定的伪随机内容（压缩后大小与原文不同）。
fn bytes(seed: u32, len: usize) -> Vec<u8> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(1);
    (0..len)
        .map(|i| {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            if i % 7 == 0 { b'a' } else { x as u8 }
        })
        .collect()
}

fn sha256(b: &[u8]) -> String {
    hex(&Sha256::digest(b))
}

/// 测试用的包：本平台的动态库与一个别的平台的条目，deflate 压缩。
fn package(lib: &[u8]) -> Vec<u8> {
    let mut zip = zip::ZipWriter::new(io::Cursor::new(Vec::new()));
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);
    for (name, body) in [
        (
            "runtimes/other-rid/native/other.bin".to_string(),
            &b"other"[..],
        ),
        (
            format!("runtimes/test-rid/native/{RUNTIME_LIBRARY_NAME}"),
            lib,
        ),
    ] {
        zip.start_file(name, options).unwrap();
        zip.write_all(body).unwrap();
    }
    zip.finish().unwrap().into_inner()
}

/// 把同样长度的内容改掉一个字节（长度对，哈希不对）。
fn tampered(b: &[u8]) -> Vec<u8> {
    let mut t = b.to_vec();
    t[b.len() / 2] ^= 0xff;
    t
}

struct Upstream {
    server: TestServer,
    lib: Vec<u8>,
    package: Vec<u8>,
    model: Vec<u8>,
    catalog: Catalog,
}

impl Upstream {
    fn new() -> Self {
        let lib = bytes(1, 96 * 1024);
        let package = package(&lib);
        let model = bytes(2, 64 * 1024);
        let catalog = Catalog {
            runtime: Some(RuntimeSpec {
                item_id: RUNTIME.into(),
                name: "ONNX Runtime (CPU)".into(),
                version: "9.9.9".into(),
                package_path: PACKAGE_PATH.into(),
                package_file: PACKAGE_FILE.into(),
                package_size: package.len() as u64,
                package_sha512: base64(&Sha512::digest(&package)),
                entry: format!("runtimes/test-rid/native/{RUNTIME_LIBRARY_NAME}"),
                library: FileSpec {
                    name: RUNTIME_LIBRARY_NAME.into(),
                    size: lib.len() as u64,
                    sha256: sha256(&lib),
                },
                dir: "onnxruntime-9.9.9-cpu".into(),
                license: "MIT".into(),
                homepage: "https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/9.9.9".into(),
            }),
            models: vec![ModelSpec {
                item_id: MODEL.into(),
                name: "WD Test Tagger".into(),
                repo: format!("Test/{MODEL}"),
                revision: REVISION.into(),
                model: FileSpec {
                    name: "model.onnx".into(),
                    size: model.len() as u64,
                    sha256: sha256(&model),
                },
                tags: FileSpec {
                    name: "selected_tags.csv".into(),
                    size: TAGS.len() as u64,
                    sha256: sha256(TAGS.as_bytes()),
                },
                license: "apache-2.0".into(),
                recommended: true,
            }],
        };
        Self {
            server: TestServer::start(),
            lib,
            package,
            model,
            catalog,
        }
    }

    /// 来源 `name` 的根地址（同一个服务器上以路径前缀区分）。
    fn source(&self, name: &str) -> String {
        self.server.url(&format!("/{name}"))
    }

    fn package_route(&self, source: &str, route: Route) {
        self.server
            .route(&format!("/{source}/{PACKAGE_PATH}"), route);
    }

    fn model_route(&self, source: &str, file: &str, route: Route) {
        self.server.route(
            &format!("/{source}/Test/{MODEL}/resolve/{REVISION}/{file}"),
            route,
        );
    }

    /// 来源 `source` 提供正确的模型文件。
    fn serve_model(&self, source: &str) {
        self.model_route(source, "model.onnx", Route::File(self.model.clone()));
        self.model_route(
            source,
            "selected_tags.csv",
            Route::File(TAGS.as_bytes().to_vec()),
        );
    }

    fn requests_for(&self, file: &str) -> Vec<(String, Option<String>)> {
        self.server
            .requests()
            .into_iter()
            .filter(|r| r.path.ends_with(file))
            .map(|r| (r.path, r.range))
            .collect()
    }
}

fn client() -> Client {
    let config = NetConfig {
        proxy: ProxySetting::Disabled,
        ..NetConfig::new("descrit-test")
    };
    Client::for_tests(
        config,
        TestOptions {
            allow_local_http: true,
            ..TestOptions::default()
        },
    )
    .unwrap()
}

/// 模拟 Windows 的语义：重命名的目标已存在时失败；锁定的文件（被加载的动态库）与含有它的目录不能删除，
/// 含有它的目录也不能重命名。
#[derive(Default)]
struct WindowsFs {
    locked: Mutex<Vec<PathBuf>>,
}

impl WindowsFs {
    fn lock(&self, path: &Path) {
        self.locked.lock().unwrap().push(path.to_path_buf());
    }

    fn holds_lock(&self, path: &Path) -> bool {
        self.locked
            .lock()
            .unwrap()
            .iter()
            .any(|l| l.starts_with(path))
    }
}

impl Fs for WindowsFs {
    fn rename(&self, from: &Path, to: &Path) -> io::Result<()> {
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "the target exists",
            ));
        }
        if self.holds_lock(from) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a file in use",
            ));
        }
        fs::rename(from, to)
    }

    fn remove_dir_all(&self, path: &Path) -> io::Result<()> {
        if self.holds_lock(path) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "a file in use",
            ));
        }
        fs::remove_dir_all(path)
    }
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    up: Upstream,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(root.join("models")).unwrap();
        Self {
            _tmp: tmp,
            root,
            up: Upstream::new(),
        }
    }

    fn data(&self) -> PathBuf {
        self.root.join("data")
    }

    fn models_dir(&self) -> PathBuf {
        self.root.join("models")
    }

    fn managed(&self) -> PathBuf {
        self.data().join("runtime").join("managed")
    }

    fn open_with(&self, fs: Arc<dyn Fs>) -> OrtModels {
        let mut config = MlConfig::new(self.data());
        config.models_dir = self.models_dir();
        let sources: Vec<String> = ["a", "b", "c"].map(|s| self.up.source(s)).to_vec();
        config.nuget_sources.clone_from(&sources);
        config.huggingface_endpoints = sources;
        OrtModels::open_full(config, None, None, self.up.catalog.clone(), fs).with_net(client())
    }

    fn open(&self) -> OrtModels {
        self.open_with(Arc::new(StdFs))
    }

    fn sources(&self, names: &[&str]) -> Vec<String> {
        names.iter().map(|s| self.up.source(s)).collect()
    }
}

/// 记录回调。`local` 可以在别的线程读取。
#[derive(Default)]
struct Rec {
    local: Arc<AtomicU64>,
    received: u64,
    sources: Vec<(String, String)>,
    done: Vec<String>,
}

impl FetchObserver for Rec {
    fn progress(&mut self, local: u64, received: u64) {
        self.local.store(local, Ordering::SeqCst);
        self.received += received;
    }

    fn source(&mut self, file: &str, source: &str) {
        self.sources.push((file.to_string(), source.to_string()));
    }

    fn file_done(&mut self, file: &str) {
        self.done.push(file.to_string());
    }
}

fn fetch(
    models: &OrtModels,
    job_id: JobId,
    item: &str,
    sources: &[String],
    rec: &mut Rec,
) -> Result<descrit_app::FetchDone, FetchError> {
    let cancel = AtomicBool::new(false);
    models.fetch(
        &FetchRequest {
            job_id,
            item_id: item,
            sources,
        },
        rec,
        &cancel,
    )
}

fn state(models: &OrtModels, item: &str) -> CatalogState {
    models.registry().catalog_entry(item).unwrap().state
}

fn is_empty_dir(path: &Path) -> bool {
    fs::read_dir(path).map_or(true, |mut r| r.next().is_none())
}

/// 清单项：运行库在前，大小、来源、安装位置与推荐。
#[test]
fn catalog_entries() {
    let f = Fixture::new();
    let models = f.open();
    let reg = models.registry();
    let ids: Vec<&str> = reg.catalog.iter().map(|c| c.item_id.as_str()).collect();
    assert_eq!(ids, [RUNTIME, MODEL]);
    let rt = &reg.catalog[0];
    assert_eq!(rt.state, CatalogState::NotInstalled);
    assert_eq!(rt.size, f.up.package.len() as u64);
    assert_eq!(rt.sources, f.sources(&["a", "b", "c"]));
    assert_eq!(
        PathBuf::from(&rt.destination),
        f.managed()
            .join("onnxruntime-9.9.9-cpu")
            .join(RUNTIME_LIBRARY_NAME)
    );
    assert!(rt.recommended);
    let m = &reg.catalog[1];
    assert_eq!(m.state, CatalogState::NotInstalled);
    assert_eq!(m.size, (f.up.model.len() + TAGS.len()) as u64);
    assert_eq!(PathBuf::from(&m.destination), f.models_dir().join(MODEL));
    assert_eq!(m.version, REVISION);
    assert_eq!(
        m.homepage.as_deref(),
        Some("https://huggingface.co/Test/wd-test-tagger")
    );
    assert_eq!(
        m.files
            .iter()
            .map(|x| (x.name.as_str(), x.size))
            .collect::<Vec<_>>(),
        [
            ("model.onnx", f.up.model.len() as u64),
            ("selected_tags.csv", TAGS.len() as u64)
        ]
    );
}

/// 运行库：第一个来源 404、第二个哈希不符、第三个成功；托管的动态库与清单一致，staging 与其它版本被删除；
/// 之后查找运行库时找到托管的（核对通过）。损坏后为 damaged，跳过不加载，重新获取后恢复。
#[test]
fn runtime_install_falls_back_and_replaces_damaged() {
    let f = Fixture::new();
    f.up.package_route("a", Route::Status(404));
    f.up.package_route("b", Route::File(tampered(&f.up.package)));
    f.up.package_route("c", Route::File(f.up.package.clone()));
    let old = f.managed().join("onnxruntime-1.0.0-cpu");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join(RUNTIME_LIBRARY_NAME), b"old").unwrap();

    let models = f.open();
    let mut rec = Rec::default();
    let done = fetch(
        &models,
        job(1),
        RUNTIME,
        &f.sources(&["a", "b", "c"]),
        &mut rec,
    )
    .unwrap();
    let lib = f
        .managed()
        .join("onnxruntime-9.9.9-cpu")
        .join(RUNTIME_LIBRARY_NAME);
    assert_eq!(PathBuf::from(&done.path), lib);
    assert_eq!(fs::read(&lib).unwrap(), f.up.lib);
    assert_eq!(
        rec.sources
            .iter()
            .map(|(_, s)| s.clone())
            .collect::<Vec<_>>(),
        f.sources(&["a", "b", "c"])
    );
    assert_eq!(rec.done, [PACKAGE_FILE]);
    assert_eq!(rec.local.load(Ordering::SeqCst), f.up.package.len() as u64);
    assert_eq!(
        rec.received,
        2 * f.up.package.len() as u64,
        "不符的来源下载的字节也计入"
    );
    assert!(is_empty_dir(&f.managed().join(RUNTIME_STAGING)));
    assert!(!old.exists(), "其它版本被删除");

    let reg = models.rescan();
    assert_eq!(
        reg.catalog_entry(RUNTIME).unwrap().state,
        CatalogState::Installed
    );
    // 测试用的「动态库」不能真的加载，但查找到的是托管的、核对通过的那个
    assert_eq!(reg.runtime.origin, Some(RuntimeOrigin::Managed));
    assert!(reg.runtime.verified);
    assert_eq!(
        reg.runtime.library_path.as_deref().map(PathBuf::from),
        Some(lib.clone())
    );

    // 损坏：damaged，不加载。状态按文件戳缓存哈希：同样大小、在同一个时间戳刻度内的改动看不出来，测试中把修改时间
    // 设成另一个值（实际的改动总在安装之后很久）；加载前的核对不用缓存
    fs::write(&lib, tampered(&f.up.lib)).unwrap();
    fs::File::options()
        .write(true)
        .open(&lib)
        .unwrap()
        .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(1_000_000))
        .unwrap();
    let reg = models.rescan();
    assert_eq!(
        reg.catalog_entry(RUNTIME).unwrap().state,
        CatalogState::Damaged
    );
    assert_eq!(reg.runtime.origin, None, "不符的托管运行库被跳过");
    // 只剩下目录：仍是 damaged
    fs::remove_file(&lib).unwrap();
    assert_eq!(state(&models, RUNTIME), CatalogState::Damaged);
    assert_eq!(
        models.rescan().catalog_entry(RUNTIME).unwrap().state,
        CatalogState::Damaged
    );
    fetch(
        &models,
        job(2),
        RUNTIME,
        &f.sources(&["c"]),
        &mut Rec::default(),
    )
    .unwrap();
    assert_eq!(fs::read(&lib).unwrap(), f.up.lib);
    assert_eq!(
        models.rescan().catalog_entry(RUNTIME).unwrap().state,
        CatalogState::Installed
    );
}

/// 在 Windows 的语义下：damaged 的托管目录先删除再放入（不依赖重命名替换）；仍被加载的旧版本删除失败时忽略，
/// 之后（启动时的清理）再删。
#[test]
fn runtime_install_with_windows_semantics() {
    let f = Fixture::new();
    f.up.package_route("a", Route::File(f.up.package.clone()));
    let windows = Arc::new(WindowsFs::default());
    let old = f.managed().join("onnxruntime-1.0.0-cpu");
    fs::create_dir_all(&old).unwrap();
    fs::write(old.join(RUNTIME_LIBRARY_NAME), b"old").unwrap();
    windows.lock(&old.join(RUNTIME_LIBRARY_NAME));
    let damaged = f.managed().join("onnxruntime-9.9.9-cpu");
    fs::create_dir_all(&damaged).unwrap();
    fs::write(damaged.join(RUNTIME_LIBRARY_NAME), b"damaged").unwrap();

    let models = f.open_with(windows.clone());
    assert_eq!(state(&models, RUNTIME), CatalogState::Damaged);
    fetch(
        &models,
        job(1),
        RUNTIME,
        &f.sources(&["a"]),
        &mut Rec::default(),
    )
    .unwrap();
    assert_eq!(
        fs::read(damaged.join(RUNTIME_LIBRARY_NAME)).unwrap(),
        f.up.lib
    );
    assert!(old.exists(), "被加载的旧版本删除失败，忽略");
    windows.locked.lock().unwrap().clear();
    assert_eq!(models.sweep_fetch_staging(&[]), 0);
    assert!(!old.exists(), "启动时的清理再删一次");
}

/// 运行库失败：全部来源失败时，只要有一个来源哈希不符即为 checksum；包内的动态库与清单不符（例如比清单的
/// 大小大）也是 checksum。
#[test]
fn runtime_failures() {
    let f = Fixture::new();
    let models = f.open();
    f.up.package_route("a", Route::Status(404));
    f.up.package_route("b", Route::File(tampered(&f.up.package)));
    let err = fetch(
        &models,
        job(1),
        RUNTIME,
        &f.sources(&["a"]),
        &mut Rec::default(),
    )
    .unwrap_err();
    assert!(
        matches!(&err, FetchError::Sources { checksum: false, message } if message.contains("404")),
        "{err:?}"
    );
    let err = fetch(
        &models,
        job(1),
        RUNTIME,
        &f.sources(&["b", "a"]),
        &mut Rec::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, FetchError::Sources { checksum: true, .. }),
        "{err:?}"
    );
    let part = f
        .managed()
        .join(RUNTIME_STAGING)
        .join(job(1).to_string())
        .join("package.nupkg.part");
    assert!(
        fs::metadata(&part).map_or(true, |m| m.len() == 0),
        "不符的内容已丢弃"
    );

    // 清单中的动态库比包里的小：解压超过上限即失败
    let mut catalog = f.up.catalog.clone();
    let rt = catalog.runtime.as_mut().unwrap();
    rt.library.size -= 1;
    let mut config = MlConfig::new(f.data());
    config.models_dir = f.models_dir();
    let small =
        OrtModels::open_full(config, None, None, catalog, Arc::new(StdFs)).with_net(client());
    f.up.package_route("c", Route::File(f.up.package.clone()));
    let err = fetch(
        &small,
        job(2),
        RUNTIME,
        &f.sources(&["c"]),
        &mut Rec::default(),
    )
    .unwrap_err();
    assert!(
        matches!(&err, FetchError::Sources { checksum: true, message } if message.contains("catalog expects")),
        "{err:?}"
    );
    assert!(!f.managed().join("onnxruntime-9.9.9-cpu").exists());

    // 没有 HTTP 客户端
    let mut config = MlConfig::new(f.data());
    config.models_dir = f.models_dir();
    let offline = OrtModels::open_full(config, None, None, f.up.catalog.clone(), Arc::new(StdFs));
    assert!(matches!(
        fetch(
            &offline,
            job(3),
            RUNTIME,
            &f.sources(&["c"]),
            &mut Rec::default()
        ),
        Err(FetchError::Sources {
            checksum: false,
            ..
        })
    ));
    assert!(matches!(
        fetch(
            &models,
            job(4),
            "missing",
            &f.sources(&["c"]),
            &mut Rec::default()
        ),
        Err(FetchError::UnknownItem(_))
    ));
}

/// 模型：逐个文件依次尝试来源；manifest 按清单写入（source.url 为上游页面，不是镜像）；安装后为 installed。
#[test]
fn model_install_writes_the_manifest() {
    let f = Fixture::new();
    f.up.model_route("a", "model.onnx", Route::Status(404));
    f.up.model_route("b", "model.onnx", Route::File(tampered(&f.up.model)));
    f.up.serve_model("c");
    let models = f.open();
    let mut rec = Rec::default();
    let done = fetch(
        &models,
        job(1),
        MODEL,
        &f.sources(&["a", "b", "c"]),
        &mut rec,
    )
    .unwrap();
    let dir = f.models_dir().join(MODEL);
    assert_eq!(PathBuf::from(&done.path), dir);
    assert_eq!(fs::read(dir.join("model.onnx")).unwrap(), f.up.model);
    assert_eq!(
        fs::read_to_string(dir.join("selected_tags.csv")).unwrap(),
        TAGS
    );
    assert_eq!(rec.done, ["model.onnx", "selected_tags.csv"]);
    let tried: Vec<(&str, String)> = rec
        .sources
        .iter()
        .map(|(file, s)| (file.as_str(), s.clone()))
        .collect();
    assert_eq!(
        tried,
        [
            ("model.onnx", f.up.source("a")),
            ("model.onnx", f.up.source("b")),
            ("model.onnx", f.up.source("c")),
            // 每个文件都从第一个来源开始
            ("selected_tags.csv", f.up.source("a")),
            ("selected_tags.csv", f.up.source("b")),
            ("selected_tags.csv", f.up.source("c")),
        ]
    );
    assert_eq!(
        rec.local.load(Ordering::SeqCst),
        (f.up.model.len() + TAGS.len()) as u64
    );
    assert!(is_empty_dir(&f.models_dir().join(MODEL_STAGING)));

    let manifest = fs::read(dir.join("manifest.json")).unwrap();
    let json: serde_json::Value = serde_json::from_slice(&manifest).unwrap();
    assert_eq!(
        json,
        serde_json::json!({
            "schema": "descrit.model.v1",
            "name": "WD Test Tagger",
            "task": "tagger",
            "architecture": "wd14",
            "files": {
                "model": { "path": "model.onnx", "sha256": sha256(&f.up.model) },
                "tags": { "path": "selected_tags.csv", "sha256": sha256(TAGS.as_bytes()) },
            },
            "thresholds": { "general": 0.35, "character": 0.85 },
            "verbatim": "wd14-kaomoji",
            "source": {
                "url": "https://huggingface.co/Test/wd-test-tagger",
                "revision": REVISION,
                "license": "apache-2.0",
            },
        })
    );
    Manifest::parse(&manifest, MODEL).expect("the written manifest is valid");

    let reg = models.rescan();
    let m = reg.get(MODEL).unwrap();
    assert_eq!(m.manifest, ManifestSource::File);
    assert_eq!(m.problem, None);
    assert_eq!(m.name, "WD Test Tagger");
    assert_eq!(m.license.as_deref(), Some("apache-2.0"));
    assert_eq!(
        reg.catalog_entry(MODEL).unwrap().state,
        CatalogState::Installed
    );
}

/// 模型的状态与放置：手动放置的目录与符号链接为 present，执行时被占用为 Occupied（下载的部分保留）；
/// 按清单安装过、但文件缺失或 manifest 不合法时为 damaged，重新获取时替换原目录（Windows 语义下也可以）。
#[test]
fn model_states_and_placement() {
    let f = Fixture::new();
    f.up.serve_model("a");
    let windows = Arc::new(WindowsFs::default());
    let models = f.open_with(windows.clone());
    let dir = f.models_dir().join(MODEL);
    let sources = f.sources(&["a"]);

    // 手动放置的模型（没有 manifest）
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("model.onnx"), b"manual").unwrap();
    fs::write(dir.join("selected_tags.csv"), TAGS).unwrap();
    assert_eq!(
        models.rescan().catalog_entry(MODEL).unwrap().state,
        CatalogState::Present
    );
    let err = fetch(&models, job(1), MODEL, &sources, &mut Rec::default()).unwrap_err();
    assert!(matches!(err, FetchError::Occupied(_)), "{err:?}");
    assert_eq!(fs::read(dir.join("model.onnx")).unwrap(), b"manual");
    let staged = f
        .models_dir()
        .join(MODEL_STAGING)
        .join(job(1).to_string())
        .join("model");
    assert_eq!(
        fs::read(staged.join("model.onnx")).unwrap(),
        f.up.model,
        "下载的部分保留，之后可以重试"
    );

    // 移走手动放置的目录后重试：不再下载已核对过的文件
    fs::remove_dir_all(&dir).unwrap();
    f.up.server.clear_requests();
    fetch(&models, job(1), MODEL, &sources, &mut Rec::default()).unwrap();
    assert!(
        f.up.server.requests().is_empty(),
        "{:?}",
        f.up.server.requests()
    );
    assert_eq!(
        models.rescan().catalog_entry(MODEL).unwrap().state,
        CatalogState::Installed
    );

    // 标签表缺失：damaged，替换原目录
    fs::remove_file(dir.join("selected_tags.csv")).unwrap();
    fs::write(dir.join("extra.txt"), b"left over").unwrap();
    assert_eq!(
        models.rescan().catalog_entry(MODEL).unwrap().state,
        CatalogState::Damaged
    );
    fetch(&models, job(2), MODEL, &sources, &mut Rec::default()).unwrap();
    assert_eq!(
        fs::read_to_string(dir.join("selected_tags.csv")).unwrap(),
        TAGS
    );
    assert!(!dir.join("extra.txt").exists(), "原目录被替换");
    assert!(is_empty_dir(&f.models_dir().join(MODEL_STAGING)));
    assert_eq!(
        models.rescan().catalog_entry(MODEL).unwrap().state,
        CatalogState::Installed
    );

    // manifest 不合法，但仍指向清单中的 sha256：damaged
    let manifest = fs::read_to_string(dir.join("manifest.json")).unwrap();
    fs::write(
        dir.join("manifest.json"),
        manifest.replacen('{', "{\n  \"unknown\": 1,", 1),
    )
    .unwrap();
    let reg = models.rescan();
    assert_eq!(
        reg.get(MODEL).unwrap().problem,
        Some(descrit_domain::ModelProblem::ManifestInvalid)
    );
    assert_eq!(
        reg.catalog_entry(MODEL).unwrap().state,
        CatalogState::Damaged
    );
    // manifest 指向别的 sha256：present
    fs::write(
        dir.join("manifest.json"),
        manifest.replace(&sha256(&f.up.model), &"0".repeat(64)),
    )
    .unwrap();
    assert_eq!(
        models.rescan().catalog_entry(MODEL).unwrap().state,
        CatalogState::Present
    );

    // 符号链接：present
    fs::remove_dir_all(&dir).unwrap();
    let elsewhere = f.root.join("elsewhere");
    fs::create_dir_all(&elsewhere).unwrap();
    if crate::test_util::try_symlink(&elsewhere, &dir) {
        assert_eq!(
            models.rescan().catalog_entry(MODEL).unwrap().state,
            CatalogState::Present
        );
        assert!(matches!(
            fetch(&models, job(3), MODEL, &sources, &mut Rec::default()),
            Err(FetchError::Occupied(_))
        ));
    }
}

/// 全部来源失败时的错误：都是网络错误（含长度不符）时 checksum 为 false，有一个来源哈希不符时为 true；
/// 长度不符的内容被丢弃。
#[test]
fn model_source_errors() {
    let f = Fixture::new();
    let models = f.open();
    f.up.model_route("a", "model.onnx", Route::Status(500));
    f.up.model_route(
        "b",
        "model.onnx",
        Route::File(f.up.model[..f.up.model.len() - 10].to_vec()),
    );
    f.up.model_route("c", "model.onnx", Route::File(tampered(&f.up.model)));
    let err = fetch(
        &models,
        job(1),
        MODEL,
        &f.sources(&["a", "b"]),
        &mut Rec::default(),
    )
    .unwrap_err();
    assert!(
        matches!(&err, FetchError::Sources { checksum: false, message } if message.contains("model.onnx")),
        "{err:?}"
    );
    let part = f
        .models_dir()
        .join(MODEL_STAGING)
        .join(job(1).to_string())
        .join("model")
        .join("model.onnx.part");
    assert!(
        fs::metadata(&part).map_or(true, |m| m.len() == 0),
        "长度不符的内容被丢弃"
    );
    let err = fetch(
        &models,
        job(1),
        MODEL,
        &f.sources(&["a", "c", "b"]),
        &mut Rec::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, FetchError::Sources { checksum: true, .. }),
        "{err:?}"
    );
    assert_eq!(state(&models, MODEL), CatalogState::NotInstalled);
}

/// 取消：下载中设置取消标记后立即返回（不等文件下载完），保留已下载的部分；之后从那里续传（Range），
/// 网络字节只计续传的部分。连接中断同样保留、续传。
#[test]
fn cancel_and_resume() {
    let f = Fixture::new();
    let models = Arc::new(f.open());
    let len = f.up.model.len() as u64;
    f.up.model_route(
        "a",
        "model.onnx",
        Route::Slow {
            body: f.up.model.clone(),
            chunk: 1024,
            delay: Duration::from_millis(20),
        },
    );
    let cancel = Arc::new(AtomicBool::new(false));
    let local = Arc::new(AtomicU64::new(0));
    let worker = {
        let (models, cancel, local) = (models.clone(), cancel.clone(), local.clone());
        let sources = f.sources(&["a"]);
        std::thread::spawn(move || {
            let mut rec = Rec {
                local,
                ..Rec::default()
            };
            let result = models.fetch(
                &FetchRequest {
                    job_id: job(1),
                    item_id: MODEL,
                    sources: &sources,
                },
                &mut rec,
                &cancel,
            );
            (result, rec)
        })
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while local.load(Ordering::SeqCst) < 4096 {
        assert!(Instant::now() < deadline, "no progress");
        std::thread::sleep(Duration::from_millis(5));
    }
    let cancelled_at = Instant::now();
    cancel.store(true, Ordering::SeqCst);
    let (result, _) = worker.join().unwrap();
    assert_eq!(result.unwrap_err(), FetchError::Interrupted);
    assert!(
        cancelled_at.elapsed() < Duration::from_millis(1000),
        "取消立即生效"
    );
    let part = f
        .models_dir()
        .join(MODEL_STAGING)
        .join(job(1).to_string())
        .join("model")
        .join("model.onnx.part");
    let have = fs::metadata(&part).unwrap().len();
    assert!(have > 0 && have < len, "{have}");

    // 续传
    f.up.serve_model("a");
    f.up.server.clear_requests();
    let mut rec = Rec::default();
    fetch(&models, job(1), MODEL, &f.sources(&["a"]), &mut rec).unwrap();
    assert_eq!(
        f.up.requests_for("model.onnx")
            .into_iter()
            .map(|(_, range)| range)
            .collect::<Vec<_>>(),
        [Some(format!("bytes={have}-"))]
    );
    assert_eq!(rec.received, len - have + TAGS.len() as u64);

    // 连接中断：保留，下次续传
    fs::remove_dir_all(f.models_dir().join(MODEL)).unwrap();
    f.up.model_route(
        "a",
        "model.onnx",
        Route::Truncate {
            body: f.up.model.clone(),
            after: 5000,
        },
    );
    let err = fetch(
        &models,
        job(2),
        MODEL,
        &f.sources(&["a"]),
        &mut Rec::default(),
    )
    .unwrap_err();
    assert!(
        matches!(
            err,
            FetchError::Sources {
                checksum: false,
                ..
            }
        ),
        "{err:?}"
    );
    f.up.serve_model("a");
    f.up.server.clear_requests();
    fetch(
        &models,
        job(2),
        MODEL,
        &f.sources(&["a"]),
        &mut Rec::default(),
    )
    .unwrap();
    assert_eq!(
        f.up.requests_for("model.onnx")[0].1.as_deref(),
        Some("bytes=5000-")
    );
}

/// 续传得到的文件哈希不符（前半段来自别处）：从头再下载一次同一来源。
#[test]
fn resumed_mismatch_restarts_from_the_beginning() {
    let f = Fixture::new();
    f.up.serve_model("a");
    let models = f.open();
    let dir = f
        .models_dir()
        .join(MODEL_STAGING)
        .join(job(1).to_string())
        .join("model");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("model.onnx.part"), vec![0u8; 1000]).unwrap();
    fetch(
        &models,
        job(1),
        MODEL,
        &f.sources(&["a"]),
        &mut Rec::default(),
    )
    .unwrap();
    assert_eq!(
        f.up.requests_for("model.onnx")
            .into_iter()
            .map(|(_, range)| range)
            .collect::<Vec<_>>(),
        [Some("bytes=1000-".to_string()), None]
    );
    assert_eq!(
        fs::read(f.models_dir().join(MODEL).join("model.onnx")).unwrap(),
        f.up.model
    );
}

/// staging：移除任务时删除它的（两处都看）；启动时只保留给出的任务的。
#[test]
fn staging_discard_and_sweep() {
    let f = Fixture::new();
    let models = f.open();
    let roots = [
        f.models_dir().join(MODEL_STAGING),
        f.managed().join(RUNTIME_STAGING),
    ];
    for root in &roots {
        for n in [1, 2, 3] {
            let d = root.join(job(n).to_string());
            fs::create_dir_all(&d).unwrap();
            fs::write(d.join("x.part"), b"x").unwrap();
        }
    }
    models.discard_fetch(job(3));
    assert!(roots.iter().all(|r| !r.join(job(3).to_string()).exists()));
    assert_eq!(models.sweep_fetch_staging(&[job(1)]), 2);
    for root in &roots {
        assert!(root.join(job(1).to_string()).exists());
        assert!(!root.join(job(2).to_string()).exists());
    }
}

/// 已按清单安装时获取直接完成，不下载、不删除也不替换：双击产生的第二个任务，以及上次执行在放置之后、记为
/// 完成之前被终止后的续跑（同一个任务，staging 中可能还有残留）。运行库可能已被加载（Windows 上被锁定）。
#[test]
fn fetch_is_idempotent_once_installed() {
    let f = Fixture::new();
    f.up.package_route("a", Route::File(f.up.package.clone()));
    f.up.serve_model("a");
    let windows = Arc::new(WindowsFs::default());
    let models = f.open_with(windows.clone());
    let sources = f.sources(&["a"]);
    let runtime = fetch(&models, job(1), RUNTIME, &sources, &mut Rec::default()).unwrap();
    let model = fetch(&models, job(2), MODEL, &sources, &mut Rec::default()).unwrap();
    let lib = PathBuf::from(&runtime.path);
    let model_dir = PathBuf::from(&model.path);
    windows.lock(&lib);
    fs::write(lib.parent().unwrap().join("marker"), b"kept").unwrap();
    fs::write(model_dir.join("marker"), b"kept").unwrap();
    let requests = f.up.server.requests().len();

    // 被终止在放置之后：这次执行的 staging 还在
    let runtime_staging = f.managed().join(RUNTIME_STAGING).join(job(1).to_string());
    let model_staging = f.models_dir().join(MODEL_STAGING).join(job(2).to_string());
    for dir in [&runtime_staging, &model_staging] {
        fs::create_dir_all(dir).unwrap();
        fs::write(dir.join("leftover.part"), b"x").unwrap();
    }
    for (id, item) in [
        (job(1), RUNTIME),
        (job(2), MODEL),
        (job(3), RUNTIME),
        (job(4), MODEL),
    ] {
        let mut rec = Rec::default();
        let done = fetch(&models, id, item, &sources, &mut rec).unwrap();
        let expected = if item == RUNTIME { &runtime } else { &model };
        assert_eq!(&done, expected, "{item}");
        assert_eq!(rec.received, 0, "{item}: 没有下载");
    }
    assert_eq!(f.up.server.requests().len(), requests, "没有发出请求");
    assert!(
        !runtime_staging.exists() && !model_staging.exists(),
        "残留的 staging 被删除"
    );
    assert_eq!(fs::read(&lib).unwrap(), f.up.lib);
    assert!(
        lib.parent().unwrap().join("marker").exists(),
        "托管目录没有被替换"
    );
    assert!(model_dir.join("marker").exists(), "模型目录没有被替换");
    assert_eq!(
        models.rescan().catalog_entry(RUNTIME).unwrap().state,
        CatalogState::Installed
    );
}

/// staging 中已核对过的文件在两次执行之间被改动（大小不变）：复用前重新核对，不符时重新下载。
#[test]
fn staged_files_are_verified_again_before_reuse() {
    let f = Fixture::new();
    f.up.model_route("a", "model.onnx", Route::File(f.up.model.clone()));
    f.up.model_route("a", "selected_tags.csv", Route::Status(500));
    let models = f.open();
    let sources = f.sources(&["a"]);
    assert!(fetch(&models, job(1), MODEL, &sources, &mut Rec::default()).is_err());
    let staged = f
        .models_dir()
        .join(MODEL_STAGING)
        .join(job(1).to_string())
        .join("model")
        .join("model.onnx");
    assert_eq!(
        fs::read(&staged).unwrap(),
        f.up.model,
        "已核对的文件留在 staging 中"
    );
    assert_eq!(f.up.requests_for("model.onnx").len(), 1);

    fs::write(&staged, tampered(&f.up.model)).unwrap();
    f.up.serve_model("a");
    let done = fetch(&models, job(1), MODEL, &sources, &mut Rec::default()).unwrap();
    assert_eq!(f.up.requests_for("model.onnx").len(), 2, "重新下载");
    assert_eq!(
        fs::read(PathBuf::from(&done.path).join("model.onnx")).unwrap(),
        f.up.model
    );
    assert_eq!(
        models.rescan().catalog_entry(MODEL).unwrap().state,
        CatalogState::Installed
    );
}

/// 包中条目声明的大小与实际不符（声明的小）：解压时按清单大小流式截止，不会写出超过清单大小的内容。
#[test]
fn extraction_stops_at_the_catalog_size_when_the_entry_lies() {
    let mut f = Fixture::new();
    let entry = format!("runtimes/test-rid/native/{RUNTIME_LIBRARY_NAME}");
    let mut longer = f.up.lib.clone();
    longer.extend_from_slice(&bytes(9, 4096));
    let package = understate(&package(&longer), &entry, f.up.lib.len() as u32);
    let rt = f.up.catalog.runtime.as_mut().unwrap();
    rt.package_size = package.len() as u64;
    rt.package_sha512 = base64(&Sha512::digest(&package));
    f.up.package_route("a", Route::File(package));
    let models = f.open();
    let err = fetch(
        &models,
        job(1),
        RUNTIME,
        &f.sources(&["a"]),
        &mut Rec::default(),
    )
    .unwrap_err();
    assert!(
        matches!(err, FetchError::Sources { checksum: true, .. }),
        "{err:?}"
    );
    let extracted = f
        .managed()
        .join(RUNTIME_STAGING)
        .join(job(1).to_string())
        .join("onnxruntime-9.9.9-cpu")
        .join(RUNTIME_LIBRARY_NAME);
    assert!(
        fs::metadata(&extracted).map_or(0, |m| m.len()) <= f.up.lib.len() as u64,
        "没有写出超过清单大小的内容"
    );
    assert!(!f.managed().join("onnxruntime-9.9.9-cpu").exists());
}

/// 把 zip 中条目 `name` 的本地文件头与中央目录中声明的解压后大小改为 `size`（不改数据）。
fn understate(zip: &[u8], name: &str, size: u32) -> Vec<u8> {
    let mut out = zip.to_vec();
    let u16_at = |b: &[u8], i: usize| usize::from(u16::from_le_bytes([b[i], b[i + 1]]));
    let mut patched = 0;
    for i in 0..zip.len().saturating_sub(46) {
        // 本地文件头：大小在 22，名称长度在 26，名称从 30 开始；中央目录：24、28、46
        let (size_at, name_len_at, name_at) = match &zip[i..i + 4] {
            [0x50, 0x4b, 0x03, 0x04] => (22, 26, 30),
            [0x50, 0x4b, 0x01, 0x02] => (24, 28, 46),
            _ => continue,
        };
        let len = u16_at(zip, i + name_len_at);
        if zip.get(i + name_at..i + name_at + len) == Some(name.as_bytes()) {
            out[i + size_at..i + size_at + 4].copy_from_slice(&size.to_le_bytes());
            patched += 1;
        }
    }
    assert_eq!(patched, 2, "local header and central directory entry");
    out
}

/// 启动时只在当前版本已安装（哈希一致）时删除托管目录中的其它版本：否则旧版本可能是唯一能用的。
#[test]
fn sweep_removes_other_versions_only_when_the_current_one_is_installed() {
    let f = Fixture::new();
    f.up.package_route("a", Route::File(f.up.package.clone()));
    let models = f.open();
    let old = f.managed().join("onnxruntime-1.0.0-cpu");
    let make_old = || {
        fs::create_dir_all(&old).unwrap();
        fs::write(old.join(RUNTIME_LIBRARY_NAME), b"old").unwrap();
    };
    make_old();
    models.sweep_fetch_staging(&[]);
    assert!(old.exists(), "当前版本没有安装");

    let done = fetch(
        &models,
        job(1),
        RUNTIME,
        &f.sources(&["a"]),
        &mut Rec::default(),
    )
    .unwrap();
    let lib = PathBuf::from(&done.path);
    // 当前版本 damaged（修改时间设成另一个值，见 runtime_install_falls_back_and_replaces_damaged）
    make_old();
    let stamp = |secs: u64| {
        fs::File::options()
            .write(true)
            .open(&lib)
            .unwrap()
            .set_modified(std::time::SystemTime::UNIX_EPOCH + Duration::from_secs(secs))
            .unwrap();
    };
    fs::write(&lib, tampered(&f.up.lib)).unwrap();
    stamp(1_000_000);
    models.sweep_fetch_staging(&[]);
    assert!(old.exists(), "当前版本 damaged");

    fs::write(&lib, &f.up.lib).unwrap();
    stamp(2_000_000);
    models.sweep_fetch_staging(&[]);
    assert!(!old.exists(), "当前版本已安装");
    assert!(lib.exists());
}
