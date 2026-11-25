//! 需要真实模型与 ONNX Runtime 的测试，默认跳过。运行方式：
//!
//! ```text
//! DESCRIT_TEST_MODEL_DIR=<含 wd-vit-tagger-v3/ 的目录> ORT_DYLIB_PATH=<libonnxruntime 的绝对路径> \
//!     cargo test -p descrit-ml --test real_model -- --nocapture
//! ```
//!
//! `wd-vit-tagger-v3/` 中放 `model.onnx`（sha256 35f23693…）与 `selected_tags.csv`（plan §3.6），不需要 manifest。
//! 计时在 release 构建下才有意义（`cargo test --release …`）。
//!
//! 同一进程只能加载一个 ONNX Runtime，模型会话也很占内存，所以各测试串行执行（`SERIAL`）。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Barrier, Mutex};
use std::time::{Duration, Instant};

use descrit_app::{ImageDecoder, ModelError, Models, RgbaImage, TaggerSession};
use descrit_domain::{ExecutionProvider, MediaType, ModelProblem, Rating};
use descrit_ml::{MlConfig, OrtModels};
use descrit_store::ImageThumbnailer;
use sha2::{Digest, Sha256};

const MODEL: &str = "wd-vit-tagger-v3";
const MODEL_SHA256: &str = "35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6";
/// selected_tags.csv 的数据行数（含 4 个 rating），等于模型输出的长度
const TAG_ROWS: usize = 10861;

static SERIAL: Mutex<()> = Mutex::new(());

/// 两个环境变量都设置了才运行；否则打印跳过原因。
fn model_dir(test: &str) -> Option<PathBuf> {
    match (
        std::env::var_os("DESCRIT_TEST_MODEL_DIR"),
        std::env::var_os("ORT_DYLIB_PATH"),
    ) {
        (Some(dir), Some(_)) => Some(PathBuf::from(dir)),
        _ => {
            println!(
                "skipped {test}: set DESCRIT_TEST_MODEL_DIR (a directory containing {MODEL}/) and ORT_DYLIB_PATH to run"
            );
            None
        }
    }
}

fn config(models_dir: &Path, data_dir: &Path) -> MlConfig {
    let mut c = MlConfig::new(data_dir.to_path_buf());
    c.models_dir = models_dir.to_path_buf();
    c
}

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures/real_model")
        .join(name)
}

fn problem(err: ModelError) -> (ModelProblem, String) {
    match err {
        ModelError::Unavailable { problem, message } => (problem, message),
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

fn scores<'a>(session: &'a dyn TaggerSession, scores: &[f32]) -> Vec<(&'a str, f32)> {
    let mut out: Vec<(&str, f32)> = session
        .tags()
        .tags
        .iter()
        .zip(scores)
        .map(|(t, s)| (t.name.as_str(), *s))
        .collect();
    out.sort_by(|a, b| b.1.total_cmp(&a.1));
    out
}

/// 进程的内存占用（Linux：/proc/self/status 的 VmRSS 与峰值 VmHWM），只用于打印。
fn memory() -> String {
    fs::read_to_string("/proc/self/status")
        .map(|s| {
            s.lines()
                .filter(|l| l.starts_with("VmRSS") || l.starts_with("VmHWM"))
                .map(|l| l.split_whitespace().collect::<Vec<_>>().join(" "))
                .collect::<Vec<_>>()
                .join(", ")
        })
        .unwrap_or_else(|_| "n/a".into())
}

/// 约 1.5 MP 的合成图（计时用）。
fn photo_like(w: u32, h: u32) -> RgbaImage {
    let mut pixels = Vec::with_capacity((w * h * 4) as usize);
    for y in 0..h {
        for x in 0..w {
            pixels.extend_from_slice(&[
                (x % 256) as u8,
                (y % 256) as u8,
                ((x ^ y) % 256) as u8,
                255,
            ]);
        }
    }
    RgbaImage {
        width: w,
        height: h,
        pixels,
    }
}

#[test]
fn loads_and_tags_with_the_real_model() {
    let Some(models_dir) = model_dir("loads_and_tags_with_the_real_model") else {
        return;
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let models = OrtModels::open(config(&models_dir, tmp.path()));

    // 注册表：运行库可用，模型可用但尚未加载
    let reg = models.registry();
    println!("runtime: {:?}", reg.runtime);
    assert_eq!(reg.runtime.problem, None, "{:?}", reg.runtime);
    let version = reg.runtime.version.clone().expect("runtime version");
    let minor: u32 = version.split('.').nth(1).unwrap().parse().unwrap();
    assert_eq!(version.split('.').next(), Some("1"));
    assert!(minor >= 17, "{version}");
    assert_eq!(reg.runtime.execution_providers, [ExecutionProvider::Cpu]);
    assert_eq!(reg.runtime.active, Some(ExecutionProvider::Cpu));
    let info = reg.get(MODEL).expect("model registered").clone();
    assert_eq!(info.problem, None);
    assert!(!info.loaded);
    assert_eq!(info.sha256, None);
    let tag_count = info.tag_count.expect("tag count") as usize;
    assert!(
        tag_count > 10_000 && tag_count <= TAG_ROWS - 4,
        "{tag_count}"
    );

    // 首次加载：带加载耗时；之后注册表给出 sha256 与输入边长
    let started = Instant::now();
    let first = models.session(MODEL).unwrap();
    let load_ms = first.load_ms.expect("first call loads the session");
    println!(
        "load: {load_ms:.0} ms (wall {:?}); memory after load: {}",
        started.elapsed(),
        memory()
    );
    let session = first.session;
    assert_eq!(session.version(), "wd-vit-tagger-v3@35f23693620b");
    assert_eq!(session.execution_provider(), ExecutionProvider::Cpu);
    assert_eq!(session.tags().tags.len(), tag_count);
    assert_eq!(session.tags().sha256, info.tags_sha256.clone().unwrap());
    let info = models.registry().get(MODEL).unwrap().clone();
    assert!(info.loaded);
    assert_eq!(info.sha256.as_deref(), Some(MODEL_SHA256));
    assert_eq!(info.input_size, Some(448));

    // 复用：不再加载，同一个会话
    let again = models.session(MODEL).unwrap();
    assert_eq!(again.load_ms, None);
    assert!(Arc::ptr_eq(&again.session, &session));
    drop(again);
    // 文件没变：重新扫描后会话仍常驻
    assert!(models.rescan().get(MODEL).unwrap().loaded);
    let after_rescan = models.session(MODEL).unwrap();
    assert_eq!(after_rescan.load_ms, None);
    assert!(Arc::ptr_eq(&after_rescan.session, &session));
    assert_eq!(models.tag_table(MODEL).unwrap(), *session.tags());

    // 推理：白底上的黑色实心圆
    let decoder = ImageThumbnailer::new(tmp.path().join("thumbs")).unwrap();
    let image = decoder
        .decode(&fixture("circle.png"), MediaType::Png)
        .unwrap();
    let input = session.prepare(&image).unwrap();
    assert_eq!(input.shape, [1, 448, 448, 3]);
    let out = session.infer(&input).unwrap();
    assert_eq!(out.scores.len(), tag_count);
    let ranked = scores(session.as_ref(), &out.scores);
    println!("circle.png: rating {:?}", out.rating);
    for (name, s) in ranked.iter().take(10) {
        println!("  {s:.3} {name}");
    }
    let score = |name: &str| ranked.iter().find(|(n, _)| *n == name).unwrap().1;
    // 实测（ONNX Runtime 1.17.3 与 1.32.0 结果相同）：no_humans 0.947、monochrome 0.906、simple_background 0.828、
    // white_background 0.822；rating general 0.968。阈值留出余量
    for expected in [
        "no_humans",
        "monochrome",
        "white_background",
        "simple_background",
    ] {
        assert!(score(expected) > 0.6, "{expected}: {}", score(expected));
    }
    for absent in ["1girl", "1boy", "solo_focus", "nude"] {
        assert!(score(absent) < 0.1, "{absent}: {}", score(absent));
    }
    let (top, confidence) = out.rating.top();
    assert_eq!(top, Rating::General);
    assert!(confidence > 0.8, "{:?}", out.rating);
    assert!(out.rating.explicit < 0.05, "{:?}", out.rating);
    // 同一输入的结果稳定
    assert_eq!(session.infer(&input).unwrap(), out);

    // 计时：约 1.5 MP 的图片（release 构建下才有意义）
    let photo = photo_like(1500, 1000);
    let (mut prepare_ms, mut infer_ms) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        let t = Instant::now();
        let input = session.prepare(&photo).unwrap();
        prepare_ms.push(t.elapsed().as_secs_f64() * 1000.0);
        let t = Instant::now();
        session.infer(&input).unwrap();
        infer_ms.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    println!(
        "1500x1000: prepare {:?} ms, infer {:?} ms",
        prepare_ms.iter().map(|v| v.round()).collect::<Vec<_>>(),
        infer_ms.iter().map(|v| v.round()).collect::<Vec<_>>()
    );
    println!("memory after inference: {}", memory());

    // 还有调用方持有会话：不卸载
    assert!(models.unload_idle().is_empty());
}

/// 并发请求同一模型只加载一次；空闲卸载只卸载没人持有的会话，sha256 保留，再次请求时重新加载。
#[test]
fn concurrent_loads_and_idle_unload() {
    let Some(models_dir) = model_dir("concurrent_loads_and_idle_unload") else {
        return;
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let mut c = config(&models_dir, tmp.path());
    c.model_idle_unload = Duration::ZERO;
    let models = Arc::new(OrtModels::open(c));

    let barrier = Arc::new(Barrier::new(4));
    let handles: Vec<_> = (0..4)
        .map(|_| {
            let (models, barrier) = (models.clone(), barrier.clone());
            std::thread::spawn(move || {
                barrier.wait();
                models.session(MODEL).unwrap()
            })
        })
        .collect();
    let loaded: Vec<_> = handles.into_iter().map(|h| h.join().unwrap()).collect();
    assert_eq!(
        loaded.iter().filter(|l| l.load_ms.is_some()).count(),
        1,
        "只有一个调用方加载"
    );
    assert!(
        loaded
            .iter()
            .all(|l| Arc::ptr_eq(&l.session, &loaded[0].session))
    );

    assert!(models.unload_idle().is_empty(), "仍被持有");
    drop(loaded);
    assert_eq!(models.unload_idle(), [MODEL]);
    let info = models.registry().get(MODEL).unwrap().clone();
    assert!(!info.loaded);
    assert_eq!(
        info.sha256.as_deref(),
        Some(MODEL_SHA256),
        "卸载后 sha256 保留"
    );
    assert_eq!(info.input_size, Some(448));
    let reloaded = models.session(MODEL).unwrap();
    assert!(reloaded.load_ms.is_some());
    println!(
        "reload (sha256 cached): {:.0} ms",
        reloaded.load_ms.unwrap()
    );
}

fn link_or_copy(from: &Path, to: &Path) {
    if fs::hard_link(from, to).is_err() {
        fs::copy(from, to).unwrap();
    }
}

/// 模型文件的问题在首次加载时才发现：校验和不符、无法解析、输出长度与标签表不符。问题留在模型上，文件变化后重试。
#[test]
fn load_problems() {
    let Some(models_dir) = model_dir("load_problems") else {
        return;
    };
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("models");
    let real = models_dir.join(MODEL);
    let tags = fs::read_to_string(real.join("selected_tags.csv")).unwrap();
    let make = |id: &str| {
        let dir = root.join(id);
        fs::create_dir_all(&dir).unwrap();
        dir
    };

    // manifest 写了错误的 sha256：在交给 ONNX Runtime 之前就拒绝
    let bad_sha = make("bad-sha");
    fs::write(bad_sha.join("model.onnx"), b"not an onnx model").unwrap();
    fs::write(bad_sha.join("selected_tags.csv"), &tags).unwrap();
    fs::write(
        bad_sha.join("manifest.json"),
        format!(
            r#"{{"schema":"descrit.model.v1","task":"tagger","architecture":"wd14","files":{{"model":{{"sha256":"{}"}}}}}}"#,
            "ab".repeat(32)
        ),
    )
    .unwrap();
    // 不是 ONNX 模型
    let garbage = make("garbage");
    fs::write(garbage.join("model.onnx"), b"not an onnx model").unwrap();
    fs::write(garbage.join("selected_tags.csv"), &tags).unwrap();
    // 真实模型配一张行数不对的标签表
    let short = make("short-tags");
    link_or_copy(&real.join("model.onnx"), &short.join("model.onnx"));
    let first_rows: String = tags.lines().take(15).map(|l| format!("{l}\n")).collect();
    fs::write(short.join("selected_tags.csv"), first_rows).unwrap();
    // manifest 写了正确的 sha256
    let pinned_dir = make("pinned");
    link_or_copy(&real.join("model.onnx"), &pinned_dir.join("model.onnx"));
    fs::write(pinned_dir.join("selected_tags.csv"), &tags).unwrap();
    let pinned_manifest = format!(
        r#"{{"schema":"descrit.model.v1","task":"tagger","architecture":"wd14","files":{{"model":{{"sha256":"{}"}}}}}}"#,
        MODEL_SHA256.to_uppercase()
    );
    fs::write(pinned_dir.join("manifest.json"), &pinned_manifest).unwrap();

    let mut c = config(&root, tmp.path());
    c.model_idle_unload = Duration::ZERO;
    let models = OrtModels::open(c);
    assert!(models.registry().models.iter().all(|m| m.problem.is_none()));

    let (p, message) = problem(models.session("bad-sha").err().unwrap());
    assert_eq!(p, ModelProblem::ChecksumMismatch, "{message}");
    let info = models.registry().get("bad-sha").unwrap().clone();
    assert_eq!(info.problem, Some(ModelProblem::ChecksumMismatch));
    let actual: String = Sha256::digest(b"not an onnx model")
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect();
    assert_eq!(info.sha256, Some(actual), "显示实际的 sha256");

    let (p, message) = problem(models.session("garbage").err().unwrap());
    assert_eq!(p, ModelProblem::LoadFailed, "{message}");
    println!("garbage: {message}");
    // 问题留在模型上：文件没变时不重试，直接返回同一个问题
    let (p2, message2) = problem(models.session("garbage").err().unwrap());
    assert_eq!((p2, &message2), (p, &message));
    assert_eq!(
        models.registry().get("garbage").unwrap().problem,
        Some(ModelProblem::LoadFailed)
    );
    // 文件变化后重试（换成正确的模型就能加载）
    fs::remove_file(garbage.join("model.onnx")).unwrap();
    link_or_copy(&real.join("model.onnx"), &garbage.join("model.onnx"));
    let fixed = models.session("garbage").unwrap();
    assert!(fixed.load_ms.is_some());
    assert_eq!(models.registry().get("garbage").unwrap().problem, None);
    drop(fixed);
    assert_eq!(models.unload_idle(), ["garbage"]);

    let (p, message) = problem(models.session("short-tags").err().unwrap());
    assert_eq!(p, ModelProblem::LoadFailed);
    assert!(
        message.contains(&TAG_ROWS.to_string()) && message.contains("14 rows"),
        "{message}"
    );

    let pinned = models.session("pinned").unwrap();
    assert!(pinned.load_ms.is_some());
    assert_eq!(pinned.session.version(), "pinned@35f23693620b");
    drop(pinned);

    // 重新扫描：文件没变的会话保留；manifest 变了就卸载，模型文件没变时 sha256 仍然保留
    assert!(models.rescan().get("pinned").unwrap().loaded);
    fs::write(
        pinned_dir.join("manifest.json"),
        format!("{pinned_manifest}\n"),
    )
    .unwrap();
    let reg = models.rescan();
    let info = reg.get("pinned").unwrap();
    assert!(!info.loaded);
    assert_eq!(info.problem, None);
    assert_eq!(info.sha256.as_deref(), Some(MODEL_SHA256));
    assert_eq!(info.input_size, Some(448));
    // 重新扫描清除加载问题（文件没变，再次加载时仍然失败）
    assert_eq!(reg.get("short-tags").unwrap().problem, None);
    assert_eq!(
        problem(models.session("short-tags").err().unwrap()).0,
        ModelProblem::LoadFailed
    );
}
