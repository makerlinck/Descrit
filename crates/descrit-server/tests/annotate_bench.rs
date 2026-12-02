//! 标注吞吐：真实的 `wd-vit-tagger-v3` 与 CPU 版 ONNX Runtime，200 张 1–2 MP 的 JPEG。
//!
//! 需要真实模型，默认跳过；设置 `DESCRIT_TEST_MODEL_DIR`（含 `wd-vit-tagger-v3/` 的模型目录）与
//! `ORT_DYLIB_PATH`（ONNX Runtime 动态库）后运行：
//! `cargo test --release -p descrit-server --test annotate_bench -- --ignored --nocapture`
//! 可选 `DESCRIT_BENCH_THREADS`（intra_threads，默认 0 即由 ONNX Runtime 决定）、`DESCRIT_BENCH_IMAGES`（默认 200）。

mod common;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use common::*;
use descrit_app::{
    LoadedSession, ModelError, ModelRegistry, Models, PreparedInput, RgbaImage, TagTable,
    TaggerOutput, TaggerSession,
};
use descrit_domain::{ExecutionProvider, Timestamp};
use descrit_runtime::MlSettings;
use image::{ImageEncoder, Rgb, RgbImage};
use reqwest::StatusCode;
use serde_json::json;

const MODEL: &str = "wd-vit-tagger-v3";

/// 记录推理调用的耗时（流水线开销 = 墙钟时间减去推理调用时间之和）。
struct Timing {
    infer_ns: AtomicU64,
    infers: AtomicU64,
}

struct TimingModels {
    inner: Arc<dyn Models>,
    timing: Arc<Timing>,
}

struct TimingSession {
    inner: Arc<dyn TaggerSession>,
    timing: Arc<Timing>,
}

impl TaggerSession for TimingSession {
    fn version(&self) -> &str {
        self.inner.version()
    }

    fn execution_provider(&self) -> ExecutionProvider {
        self.inner.execution_provider()
    }

    fn tags(&self) -> &TagTable {
        self.inner.tags()
    }

    fn prepare(&self, image: &RgbaImage) -> Result<PreparedInput, ModelError> {
        self.inner.prepare(image)
    }

    fn infer(&self, input: &PreparedInput) -> Result<TaggerOutput, ModelError> {
        let t = Instant::now();
        let out = self.inner.infer(input);
        self.timing
            .infer_ns
            .fetch_add(t.elapsed().as_nanos() as u64, Ordering::Relaxed);
        self.timing.infers.fetch_add(1, Ordering::Relaxed);
        out
    }
}

impl Models for TimingModels {
    fn registry(&self) -> ModelRegistry {
        self.inner.registry()
    }

    fn rescan(&self) -> ModelRegistry {
        self.inner.rescan()
    }

    fn tag_table(&self, model_id: &str) -> Result<TagTable, ModelError> {
        self.inner.tag_table(model_id)
    }

    fn session(&self, model_id: &str) -> Result<LoadedSession, ModelError> {
        let loaded = self.inner.session(model_id)?;
        Ok(LoadedSession {
            session: Arc::new(TimingSession {
                inner: loaded.session,
                timing: self.timing.clone(),
            }),
            load_ms: loaded.load_ms,
        })
    }

    fn unload_idle(&self) -> Vec<String> {
        self.inner.unload_idle()
    }
}

/// 1–2 MP 的 JPEG：渐变加块状纹理（接近照片的解码与缩放成本）。
fn photo(i: u32) -> Vec<u8> {
    let (w, h) = (1200 + (i * 37) % 500, 900 + (i * 53) % 300);
    let img = RgbImage::from_fn(w, h, |x, y| {
        let block = ((x / 24) * 7 + (y / 24) * 13 + i) % 64;
        Rgb([
            ((x * 255 / w) as u8).wrapping_add(block as u8),
            ((y * 255 / h) as u8).wrapping_add((block * 3) as u8),
            (((x + y) % 256) as u8) ^ (i as u8),
        ])
    });
    let mut out = Vec::new();
    image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, 88)
        .write_image(img.as_raw(), w, h, image::ExtendedColorType::Rgb8)
        .unwrap();
    out
}

/// 进程的峰值常驻内存（Linux 的 VmHWM）。
fn peak_rss_mb() -> Option<f64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|l| l.starts_with("VmHWM:"))?;
    let kb: f64 = line.split_whitespace().nth(1)?.parse().ok()?;
    Some(kb / 1024.0)
}

fn millis(job: &serde_json::Value, field: &str) -> i64 {
    Timestamp::parse(job[field].as_str().unwrap())
        .unwrap()
        .unix_millis()
}

#[tokio::test]
#[ignore = "需要真实模型：设置 DESCRIT_TEST_MODEL_DIR 与 ORT_DYLIB_PATH 后用 --ignored 运行"]
async fn annotate_throughput_real_model() {
    let (Some(models_dir), Some(runtime)) = (
        std::env::var_os("DESCRIT_TEST_MODEL_DIR"),
        std::env::var_os("ORT_DYLIB_PATH"),
    ) else {
        eprintln!("skipping: DESCRIT_TEST_MODEL_DIR and ORT_DYLIB_PATH are not set");
        return;
    };
    let threads: usize = std::env::var("DESCRIT_BENCH_THREADS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let count: u32 = std::env::var("DESCRIT_BENCH_IMAGES")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200);
    let dir = tempfile::tempdir().unwrap();
    let data = dir.path().join("data");
    let ml = MlSettings {
        models_dir: Some(PathBuf::from(&models_dir)),
        onnxruntime: Some(PathBuf::from(&runtime)),
        intra_threads: threads,
        ..MlSettings::default()
    };
    std::fs::create_dir_all(&data).unwrap();
    let inner = Arc::new(descrit_ml::OrtModels::open(descrit_ml::MlConfig {
        models_dir: dunce::canonicalize(&models_dir).unwrap(),
        data_dir: data.clone(),
        onnxruntime: ml.onnxruntime.clone(),
        execution_providers: ml.execution_providers.clone(),
        intra_threads: threads,
        model_idle_unload: ml.model_idle_unload,
        ..descrit_ml::MlConfig::new(data.clone())
    }));
    let timing = Arc::new(Timing {
        infer_ns: AtomicU64::new(0),
        infers: AtomicU64::new(0),
    });
    let models = Arc::new(TimingModels {
        inner,
        timing: timing.clone(),
    });
    let mut server = TestServer::start_with(Options {
        data_dir: Some(data),
        models: Some(models),
        ml,
        ..Options::default()
    })
    .await;
    let s = &server;
    let (_, list) = s.get("/api/models", "/api/models").await;
    assert_eq!(list["runtime"]["status"], "available", "{list}");
    let model = list["items"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["model_id"] == MODEL)
        .unwrap_or_else(|| panic!("{MODEL} not registered: {list}"))
        .clone();
    assert_eq!(model["status"], "available", "{model}");

    // 准备：导入图片；加载会话（测试推理），再用 1 张图跑一次导入词表
    let warm = s.import_root.join("warm");
    write(&warm.join("w.jpg"), &photo(9999));
    let bench = s.import_root.join("bench");
    let t = Instant::now();
    for i in 0..count {
        write(&bench.join(format!("{i:03}.jpg")), &photo(i));
    }
    let generated = t.elapsed();
    s.import_dir(&warm).await;
    let job = s.import_dir(&bench).await;
    assert_eq!(job["result"]["added"], u64::from(count), "{job}");
    let (st, test) = s
        .post(
            "/api/models/{model_id}/test",
            &format!("/api/models/{MODEL}/test"),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{test}");
    let load_ms = test["load_ms"].as_f64().unwrap();
    let warm_ids: Vec<String> = s
        .assets(json!({"text": "w"}))
        .await
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect();
    let run = json!([{"type": "tagger", "provider": "builtin:wd14", "model_id": MODEL}]);
    let (_, j) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": warm_ids}, "runs": run}),
        )
        .await;
    let warm_job = s.wait_job(j["job_id"].as_str().unwrap()).await;
    let warm_terms = warm_job["result"]["new_terms"].as_u64().unwrap();

    // 测量：其余全部图片
    let bench_ids: Vec<String> = s
        .assets(json!({}))
        .await
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .filter(|id| !warm_ids.contains(id))
        .collect();
    assert_eq!(bench_ids.len(), count as usize);
    timing.infer_ns.store(0, Ordering::SeqCst);
    timing.infers.store(0, Ordering::SeqCst);
    let (st, j) = s
        .post(
            "/api/annotate",
            "/api/annotate",
            json!({"selection": {"kind": "ids", "ids": bench_ids}, "runs": run}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED);
    let id = j["job_id"].as_str().unwrap().to_string();
    let job = loop {
        let (_, job) = s
            .get("/api/jobs/{job_id}", &format!("/api/jobs/{id}"))
            .await;
        if job["status"] == "done" || job["status"] == "failed" {
            break job;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    assert_eq!(job["status"], "done", "{job}");
    assert_eq!(job["progress"]["failed"], 0, "{job}");
    let wall_ms = (millis(&job, "finished_at") - millis(&job, "started_at")) as f64;
    let infer_ms = timing.infer_ns.load(Ordering::SeqCst) as f64 / 1e6;
    let infers = timing.infers.load(Ordering::SeqCst);
    let throughput = f64::from(count) / (wall_ms / 1000.0);
    let overhead = (wall_ms - infer_ms) / wall_ms;
    let (_, list) = s.get("/api/models", "/api/models").await;
    println!(
        "\n标注吞吐（{}）",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        }
    );
    println!(
        "- 运行库：{} {}",
        list["runtime"]["version"], list["runtime"]["library_path"]
    );
    println!(
        "- 执行提供方：{}；intra_threads：{threads}（0 = 由 ONNX Runtime 决定）",
        list["runtime"]["active"]
    );
    println!(
        "- 图片：{count} 张 JPEG（1200–1699 × 900–1199，1.1–2.0 MP），生成 {:.1} s",
        generated.as_secs_f64()
    );
    println!("- 会话加载 {load_ms:.0} ms；预热任务自动填充新建 {warm_terms} 个资源库词条");
    println!("- 结果：{}", job["result"]);
    println!(
        "- 墙钟 {:.1} s，推理调用 {infers} 次共 {:.1} s，平均 {:.0} ms/张",
        wall_ms / 1000.0,
        infer_ms / 1000.0,
        infer_ms / infers as f64
    );
    println!(
        "- 持续吞吐 {throughput:.2} 张/秒；流水线开销 {:.1}%",
        overhead * 100.0
    );
    if let Some(mb) = peak_rss_mb() {
        println!("- 峰值常驻内存（测试进程，含服务端）{mb:.0} MB");
    }
    server.stop().await;
    if !cfg!(debug_assertions) {
        assert!(throughput >= 1.0, "throughput {throughput:.2}/s");
        assert!(
            overhead <= 0.15,
            "pipeline overhead {:.1}%",
            overhead * 100.0
        );
    }
}
