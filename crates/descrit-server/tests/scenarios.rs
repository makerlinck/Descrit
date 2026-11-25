//! 端到端场景：导入（B3）、任务取消与重启续跑（B4）、WebSocket 事件（B7）。

mod common;

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::time::{Duration, Instant};

use common::*;
use descrit_runtime::Runtime;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};

fn files_under(dir: &Path) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    entries
        .map(|e| e.unwrap())
        .map(|e| {
            if e.file_type().unwrap().is_dir() {
                files_under(&e.path())
            } else {
                1
            }
        })
        .sum()
}

fn ids_of(assets: &[Value]) -> BTreeSet<String> {
    assets
        .iter()
        .map(|a| a["asset_id"].as_str().unwrap().to_string())
        .collect()
}

async fn start_import(s: &TestServer, dir: &Path) -> String {
    let (st, job) = s
        .post(
            "/api/imports/paths",
            "/api/imports/paths",
            json!({"paths": [dir]}),
        )
        .await;
    assert_eq!(st, StatusCode::ACCEPTED, "{job}");
    job["job_id"].as_str().unwrap().to_string()
}

fn processed(job: &Value) -> u64 {
    let p = &job["progress"];
    p["done"].as_u64().unwrap() + p["failed"].as_u64().unwrap() + p["skipped"].as_u64().unwrap()
}

// ---------- B3：导入 ----------

/// 混合格式目录：不支持的文件、伪装扩展名、损坏文件、重复文件、EXIF 旋转图、隐藏文件。
#[tokio::test]
async fn import_mixed_directory() {
    let mut server = TestServer::start().await;
    let s = &server;
    let mix = s.import_root.join("mix");
    let a = png(64, 32, 1);
    write(&mix.join("a.png"), &a);
    write(&mix.join("sub/a_copy.png"), &a);
    write(&mix.join("sub/deeper/a_copy2.png"), &a);
    write(&mix.join("misnamed.jpg"), &png(10, 12, 5)); // 扩展名不作数
    write(&mix.join("pic.webp"), &webp(30, 20, 4));
    write(&mix.join("rot3.jpg"), &jpeg(60, 40, 3, Some(3))); // 180°：宽高不变
    write(&mix.join("rot6.jpg"), &jpeg(60, 40, 6, Some(6))); // 90°：宽高互换
    write(&mix.join("rot8.jpg"), &jpeg(60, 40, 8, Some(8))); // 270°：宽高互换
    write(&mix.join("fake.png"), b"just some text");
    write(
        &mix.join("anim.gif"),
        b"GIF89a\x01\x00\x01\x00\x00\x00\x00;",
    );
    write(&mix.join("empty.png"), b"");
    let mut broken = png(16, 16, 9);
    broken.truncate(40); // 文件头是 PNG，但无法解码
    write(&mix.join("broken.png"), &broken);
    write(&mix.join(".hidden.png"), &png(8, 8, 7)); // 隐藏项跳过
    write(&mix.join("huge.png"), &png_header(20_000, 20_000)); // 超过像素上限

    let job = s.import_dir(&mix).await;
    assert_eq!(job["status"], "done");
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": 6, "duplicates": 2, "failed": 5})
    );
    assert_eq!(job["progress"]["total"], 13);

    // 失败项都是 unsupported_media
    let job_id = job["job_id"].as_str().unwrap();
    let (_, failed) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{job_id}/items?status=failed"),
        )
        .await;
    let failed = failed["items"].as_array().unwrap();
    let labels: BTreeSet<_> = failed
        .iter()
        .map(|i| i["label"].as_str().unwrap())
        .collect();
    assert_eq!(
        labels,
        BTreeSet::from([
            "mix/anim.gif",
            "mix/broken.png",
            "mix/empty.png",
            "mix/fake.png",
            "mix/huge.png"
        ])
    );
    // 超过尺寸上限的是 media_too_large，其余是 unsupported_media
    for item in failed {
        let expected = if item["label"] == "mix/huge.png" {
            "media_too_large"
        } else {
            "unsupported_media"
        };
        assert_eq!(item["error"]["code"], expected, "{item}");
    }

    // 宽高（EXIF 方向校正后）、格式（按文件头）、标题（首个来源文件名）
    let assets = s.assets(json!({})).await;
    let by_title: HashMap<&str, &Value> = assets
        .iter()
        .map(|a| (a["title"].as_str().unwrap(), a))
        .collect();
    let expect = [
        ("a", "image/png", 64, 32),
        ("misnamed", "image/png", 10, 12),
        ("pic", "image/webp", 30, 20),
        ("rot3", "image/jpeg", 60, 40),
        ("rot6", "image/jpeg", 40, 60),
        ("rot8", "image/jpeg", 40, 60),
    ];
    assert_eq!(by_title.len(), expect.len(), "{assets:#?}");
    for (title, mime, w, h) in expect {
        let asset = by_title[title];
        assert_eq!(
            (
                asset["mime"].as_str(),
                asset["width"].as_u64(),
                asset["height"].as_u64()
            ),
            (Some(mime), Some(w), Some(h)),
            "{title}"
        );
    }
    let a_id = by_title["a"]["asset_id"].as_str().unwrap().to_string();
    assert_eq!(by_title["a"]["byte_size"], a.len());

    // 缩略图同样按方向校正
    let rot6 = by_title["rot6"]["asset_id"].as_str().unwrap();
    let res = s
        .req(Method::GET, &format!("/media/thumbs/{rot6}"))
        .send()
        .await
        .unwrap();
    let thumb = image::load_from_memory(&res.bytes().await.unwrap()).unwrap();
    assert_eq!((thumb.width(), thumb.height()), (40, 60));

    // 去重：同一内容的三个文件合并为一个资源的三条来源
    let (_, detail) = s
        .get("/api/assets/{asset_id}", &format!("/api/assets/{a_id}"))
        .await;
    let names: Vec<_> = detail["sources"]
        .as_array()
        .unwrap()
        .iter()
        .map(|src| src["original_name"].as_str().unwrap())
        .collect();
    assert_eq!(
        names,
        vec![
            "mix/a.png",
            "mix/sub/a_copy.png",
            "mix/sub/deeper/a_copy2.png"
        ]
    );
    assert_eq!(
        detail["sources"][1]["original_path"],
        mix.join("sub").join("a_copy.png").to_str().unwrap()
    );

    // 存储：CAS 只有 6 个文件（损坏文件不留下），每个资源一张 256 缩略图，暂存区为空
    assert_eq!(files_under(&s.data_dir.join("cas")), 6);
    assert_eq!(files_under(&s.data_dir.join("tmp/cas")), 0);
    for asset in &assets {
        let id = asset["asset_id"].as_str().unwrap();
        assert!(
            s.data_dir
                .join(format!("cache/thumbs/{id}_256.jpg"))
                .exists()
        );
    }

    // 再次导入同一目录：全部是重复项，只新增来源
    let again = s.import_dir(&mix).await;
    assert_eq!(
        again["result"],
        json!({"kind": "import", "added": 0, "duplicates": 8, "failed": 5})
    );
    // 浏览器上传同一内容：来源合并，importer 不同
    let (_, up) = s
        .post("/api/imports/uploads", "/api/imports/uploads", json!({}))
        .await;
    let session = up["session_id"].as_str().unwrap();
    let (st, _) = s
        .send(
            "/api/imports/uploads/{session_id}/files",
            s.req(
                Method::POST,
                &format!("/api/imports/uploads/{session}/files"),
            )
            .multipart(form(&[("dropped/a-again.png", a.clone())])),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let (_, job) = s
        .json(
            Method::POST,
            "/api/imports/uploads/{session_id}/finish",
            &format!("/api/imports/uploads/{session}/finish"),
            None,
        )
        .await;
    let job = s.wait_job(job["job_id"].as_str().unwrap()).await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": 0, "duplicates": 1, "failed": 0})
    );
    let (_, detail) = s
        .get("/api/assets/{asset_id}", &format!("/api/assets/{a_id}"))
        .await;
    let sources = detail["sources"].as_array().unwrap();
    assert_eq!(sources.len(), 7);
    assert_eq!(sources[6]["importer"], "builtin:upload");
    assert_eq!(detail["title"], "a", "标题不随后来的来源改变");
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats["active"], 6);

    server.stop().await;
}

// ---------- B4：任务 ----------

/// 取消在两项之间生效：正在处理的项完成，剩余项记为 skipped。
///
/// 用命名管道让任务确定地停在某一项上：扫描完成后把第 `BLOCK` 项换成管道，
/// 任务读到它时阻塞，直到测试写入内容。
#[cfg(unix)]
#[tokio::test]
async fn cancel_takes_effect_between_items() {
    const TOTAL: usize = 200;
    const BLOCK: usize = 150;
    let mut server = TestServer::start().await;
    let s = &server;
    let dir = s.import_root.join("many");
    for i in 0..TOTAL {
        write(&dir.join(format!("{i:03}.png")), &png(16, 16, i as u8));
    }
    let blocker = Blocker::new(&dir.join(format!("{BLOCK:03}.png")));

    let job_id = start_import(s, &dir).await;
    let job = s
        .poll_job(&job_id, |j| !j["progress"]["total"].is_null())
        .await;
    blocker.arm();
    assert!(processed(&job) < BLOCK as u64, "{job}");

    // 等任务处理完管道之前的所有项（此时它阻塞在管道上）
    let job = s.poll_job(&job_id, |j| processed(j) >= BLOCK as u64).await;
    assert_eq!(
        processed(&job),
        BLOCK as u64,
        "job got past item {BLOCK} before the pipe was in place: {job}"
    );
    assert_eq!(job["status"], "running");
    let (st, job) = s
        .json(
            Method::POST,
            "/api/jobs/{job_id}/cancel",
            &format!("/api/jobs/{job_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(
        job["status"], "running",
        "running 的任务在当前项结束后才取消"
    );

    // 写入管道：当前项正常完成
    blocker.release(png(16, 16, 255)).await;
    let job = s.wait_job(&job_id).await;
    assert_eq!(job["status"], "cancelled");
    let left = (TOTAL - BLOCK - 1) as u64;
    assert_eq!(
        job["progress"],
        json!({"done": BLOCK + 1, "failed": 0, "skipped": left, "total": TOTAL})
    );
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": BLOCK + 1, "duplicates": 0, "failed": 0})
    );
    let (_, skipped) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{job_id}/items?status=skipped&limit=1000"),
        )
        .await;
    let skipped = skipped["items"].as_array().unwrap();
    assert_eq!(skipped.len() as u64, left);
    assert_eq!(skipped[0]["label"], format!("many/{:03}.png", BLOCK + 1));
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats["active"], BLOCK + 1);

    // 没有失败项的已取消任务不能重试
    let (st, _) = s
        .json(
            Method::POST,
            "/api/jobs/{job_id}/retry",
            &format!("/api/jobs/{job_id}/retry"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::CONFLICT);

    server.stop().await;
}

/// 导入根目录逃逸：扫描之后把文件换成指向根目录外的符号链接、任务排队期间把目录换成符号链接，
/// 都不会导入根目录外的文件。用命名管道让第一个任务停在第 100 项上，在此期间完成替换。
#[cfg(unix)]
#[tokio::test]
async fn symlink_swaps_cannot_escape_import_root() {
    const TOTAL: usize = 200;
    const BLOCK: usize = 100;
    let mut server = TestServer::start_with(Options {
        cpu_slots: Some(1), // 第二个任务在第一个结束之前保持 queued
        ..Options::default()
    })
    .await;
    let s = &server;
    let secret = s.outside.join("secret.png");
    write(&secret, &png(33, 33, 99));
    write(&s.outside.join("other.png"), &png(34, 34, 98));
    let dir = s.import_root.join("many");
    for i in 0..TOTAL {
        write(&dir.join(format!("{i:03}.png")), &png(16, 16, i as u8));
    }
    let blocker = Blocker::new(&dir.join(format!("{BLOCK:03}.png")));
    let victim = s.import_root.join("victim");
    write(&victim.join("ok.png"), &png(20, 20, 1));

    let first = start_import(s, &dir).await;
    s.poll_job(&first, |j| !j["progress"]["total"].is_null())
        .await;
    blocker.arm();
    let job = s.poll_job(&first, |j| processed(j) >= BLOCK as u64).await;
    assert_eq!(processed(&job), BLOCK as u64, "{job}");

    // 第一个任务阻塞期间：替换一个已扫描的文件；提交第二个任务后替换它的目录
    swap_for_symlink(&dir.join("150.png"), &secret);
    let second = start_import(s, &victim).await;
    let (_, queued) = s
        .get("/api/jobs/{job_id}", &format!("/api/jobs/{second}"))
        .await;
    assert_eq!(queued["status"], "queued");
    swap_for_symlink(&victim, &s.outside);

    blocker.release(png(16, 16, 255)).await;
    let job = s.wait_job(&first).await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": TOTAL - 1, "duplicates": 0, "failed": 1})
    );
    let (_, failed) = s
        .get(
            "/api/jobs/{job_id}/items",
            &format!("/api/jobs/{first}/items?status=failed"),
        )
        .await;
    assert_eq!(failed["items"][0]["label"], "many/150.png");
    assert_eq!(failed["items"][0]["error"]["code"], "path_not_allowed");

    let job = s.wait_job(&second).await;
    assert_eq!(job["status"], "failed", "{job}");
    assert_eq!(job["error"]["code"], "path_not_allowed");

    // 根目录外的两张图都没有进入资源库
    let assets = s.assets(json!({})).await;
    assert_eq!(assets.len(), TOTAL - 1);
    assert!(assets.iter().all(|a| a["width"] != 33 && a["width"] != 34));
    server.stop().await;
}

/// 根目录内指向根目录外的符号链接不会被跟随（跨平台；Windows 上无法创建符号链接时跳过）：
/// 请求的路径本身是这样的链接时 403；目录中的这类文件与子目录在扫描时跳过。
#[tokio::test]
async fn symlinks_pointing_outside_the_root_are_not_followed() {
    let mut server = TestServer::start().await;
    let s = &server;
    write(&s.outside.join("secret.png"), &png(33, 33, 99));
    let dir = s.import_root.join("links");
    write(&dir.join("ok.png"), &png(20, 20, 1));
    let linked = try_symlink(&s.outside.join("secret.png"), &dir.join("secret.png"))
        && try_symlink(&s.outside, &dir.join("outside-dir"))
        && try_symlink(&s.outside, &s.import_root.join("escape"));
    if !linked {
        server.stop().await;
        return;
    }
    let (st, e) = s
        .post(
            "/api/imports/paths",
            "/api/imports/paths",
            json!({"paths": [s.import_root.join("escape")]}),
        )
        .await;
    assert_eq!(
        (st, e["error"]["code"].as_str()),
        (StatusCode::FORBIDDEN, Some("path_not_allowed"))
    );
    let job = s.import_dir(&dir).await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": 1, "duplicates": 0, "failed": 0})
    );
    assert_eq!(job["progress"]["total"], 1, "链接没有成为任务项");
    server.stop().await;
}

/// 取消正在执行的任务（跨平台，按时间：在任务进行中取消）。Unix 上另有用命名管道精确控制的
/// cancel_takes_effect_between_items。
#[tokio::test]
async fn cancel_running_job() {
    const TOTAL: usize = 400;
    let mut server = TestServer::start().await;
    let s = &server;
    let dir = s.import_root.join("cancel");
    for i in 0..TOTAL {
        let img = png(64 + (i / 256) as u32, 64, i as u8);
        write(&dir.join(format!("{i:03}.png")), &img);
    }
    let job_id = start_import(s, &dir).await;
    s.poll_job(&job_id, |j| processed(j) >= 1).await;
    let (st, job) = s
        .json(
            Method::POST,
            "/api/jobs/{job_id}/cancel",
            &format!("/api/jobs/{job_id}/cancel"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{job}");
    let job = s.wait_job(&job_id).await;
    assert_eq!(job["status"], "cancelled");
    let p = &job["progress"];
    let (done, skipped) = (p["done"].as_u64().unwrap(), p["skipped"].as_u64().unwrap());
    assert!(done >= 1 && skipped >= 1, "{job}");
    assert_eq!(done + skipped, TOTAL as u64);
    let (_, stats) = s.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(stats["active"], done);
    server.stop().await;
}

/// 重启续跑：停止服务时正在执行的任务保持 running，下次启动时改回 queued 并续跑未完成项。
#[tokio::test]
async fn restart_resumes_interrupted_job() {
    const TOTAL: usize = 300;
    let mut server = TestServer::start().await;
    let dir = server.import_root.join("batch");
    for i in 0..TOTAL {
        // seed 只有 8 位：用宽度区分第 256 项之后的图片，保证内容各不相同
        let img = png(48 + (i / 256) as u32, 48, i as u8);
        write(&dir.join(format!("{i:03}.png")), &img);
    }
    let job_id = start_import(&server, &dir).await;
    server.poll_job(&job_id, |j| processed(j) >= 1).await;

    // 停止服务，在重新启动之前直接读取数据库中的任务状态
    let mut at_stop = Value::Null;
    server
        .restart_with(|data_dir| {
            let rt = Runtime::open(data_dir, &[]).unwrap();
            let page = rt.queries.jobs(&[], false, None, None).unwrap();
            at_stop = serde_json::to_value(&page.items[0]).unwrap();
        })
        .await;
    assert_eq!(at_stop["job_id"], job_id.as_str());
    assert_eq!(at_stop["status"], "running", "{at_stop}");
    let done_at_stop = processed(&at_stop);
    assert!(
        (1..TOTAL as u64).contains(&done_at_stop),
        "the job must be interrupted midway: {at_stop}"
    );

    let job = server.wait_job(&job_id).await;
    assert_eq!(job["status"], "done");
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": TOTAL, "duplicates": 0, "failed": 0}),
        "每一项只处理一次"
    );
    assert_eq!(job["started_at"], at_stop["started_at"]);
    assert_eq!(server.assets(json!({})).await.len(), TOTAL);
    server.stop().await;
}

/// 启动时清理上传暂存区中不再需要的数据（例如进程中断时正在接收的批次、已删除任务的会话）。
#[tokio::test]
async fn stale_upload_staging_is_removed_on_startup() {
    let mut server = TestServer::start().await;
    let staging = server.data_dir.join("tmp").join("uploads");
    let (_, up) = server
        .post("/api/imports/uploads", "/api/imports/uploads", json!({}))
        .await;
    let session = up["session_id"].as_str().unwrap().to_string();
    let orphan = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
    server
        .restart_with(|_| {
            write(
                &staging.join(orphan).join("01ARZ3NDEKTSV4RRFFQ69G5FAW"),
                b"x",
            );
            write(
                &staging.join(&session).join("01ARZ3NDEKTSV4RRFFQ69G5FAX"),
                b"y",
            );
        })
        .await;
    // 清理在开始接受请求之前完成：启动返回时已经清理
    assert!(!staging.join(orphan).exists());
    assert!(!staging.join(&session).exists());
    server.stop().await;
}

/// 关闭时某一项迟迟不结束：最多等待 shutdown_timeout，之后不再等待；任务保持 running，重启后续跑。
#[cfg(unix)]
#[tokio::test]
async fn shutdown_does_not_wait_forever_for_a_stuck_item() {
    const TOTAL: usize = 200;
    const BLOCK: usize = 150;
    let mut server = TestServer::start_with(Options {
        shutdown_timeout: Some(Duration::from_millis(300)),
        ..Options::default()
    })
    .await;
    let dir = server.import_root.join("stuck");
    for i in 0..TOTAL {
        write(&dir.join(format!("{i:03}.png")), &png(16, 16, i as u8));
    }
    let blocker = Blocker::new(&dir.join(format!("{BLOCK:03}.png")));
    let job_id = start_import(&server, &dir).await;
    server
        .poll_job(&job_id, |j| !j["progress"]["total"].is_null())
        .await;
    blocker.arm();
    let job = server
        .poll_job(&job_id, |j| processed(j) >= BLOCK as u64)
        .await;
    assert_eq!(
        processed(&job),
        BLOCK as u64,
        "job got past item {BLOCK} before the pipe was in place: {job}"
    );

    let started = Instant::now();
    server.stop().await;
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "shutdown took {:?}",
        started.elapsed()
    );
    // 放行卡住的项：它完成后看到停止标志，不再继续
    blocker.release(png(16, 16, 255)).await;

    // 卡住的线程退出、释放数据目录之后，重新启动并续跑
    let deadline = Instant::now() + Duration::from_secs(10);
    let at_stop = loop {
        match Runtime::open(&server.data_dir, &[]) {
            Ok(rt) => {
                break serde_json::to_value(
                    &rt.queries.jobs(&[], false, None, None).unwrap().items[0],
                )
                .unwrap();
            }
            Err(e) => {
                assert!(Instant::now() < deadline, "{e}");
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    assert_eq!(at_stop["status"], "running", "{at_stop}");
    server.restart_with(|_| {}).await;
    let job = server.wait_job(&job_id).await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": TOTAL, "duplicates": 0, "failed": 0})
    );
    server.stop().await;
}

/// 同一数据目录只能被一个进程使用：第二个实例（服务或 dev-seed）拒绝启动，且不清理临时文件。
#[tokio::test]
async fn second_instance_refuses_the_same_data_dir() {
    let mut server = TestServer::start().await;
    let marker = server.data_dir.join("tmp").join("cas").join("in-flight");
    write(&marker, b"partial");

    let err = Runtime::open(&server.data_dir, &[])
        .err()
        .expect("must refuse");
    assert!(err.to_string().contains("in use"), "{err}");
    let out = std::process::Command::new(env!("CARGO_BIN_EXE_descrit-server"))
        .env_remove("DESCRIT_TOKEN")
        .arg("--data-dir")
        .arg(&server.data_dir)
        .args(["dev-seed", "--count", "1"])
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("in use"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(marker.exists(), "第二个实例没有清理第一个实例的临时文件");
    let (st, _) = server.get("/api/library/stats", "/api/library/stats").await;
    assert_eq!(st, StatusCode::OK);
    server.stop().await;
}

/// 作为独立进程运行的服务（真实的二进制），用于强制终止。
struct ChildServer {
    child: std::process::Child,
    base: String,
    client: reqwest::Client,
}

impl ChildServer {
    fn start(data_dir: &Path, import_root: &Path) -> Self {
        use std::io::BufRead;
        let mut child = std::process::Command::new(env!("CARGO_BIN_EXE_descrit-server"))
            .env_remove("DESCRIT_TOKEN")
            .arg("--data-dir")
            .arg(data_dir)
            .arg("--import-root")
            .arg(import_root)
            .args(["--bind", "127.0.0.1:0", "--token", TOKEN])
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn()
            .unwrap();
        let mut line = String::new();
        std::io::BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut line)
            .unwrap();
        let base = line.split("/#token=").next().unwrap().trim().to_string();
        assert!(base.starts_with("http://127.0.0.1:"), "{line}");
        Self {
            child,
            base,
            client: reqwest::Client::new(),
        }
    }

    async fn call(&self, method: Method, path: &str, body: Option<Value>) -> Value {
        let mut rb = self
            .client
            .request(method, format!("{}{path}", self.base))
            .bearer_auth(TOKEN);
        if let Some(b) = body {
            rb = rb.json(&b);
        }
        let res = rb.send().await.unwrap();
        assert!(res.status().is_success(), "{path}: {}", res.status());
        res.json().await.unwrap()
    }

    async fn poll_job(&self, id: &str, until: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(30);
        loop {
            let job = self
                .call(Method::GET, &format!("/api/jobs/{id}"), None)
                .await;
            if until(&job) {
                return job;
            }
            assert!(Instant::now() < deadline, "{job}");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    /// 强制终止（Unix 为 SIGKILL，Windows 为 TerminateProcess），不给进程任何清理的机会。
    fn kill(mut self) {
        self.child.kill().unwrap();
        self.child.wait().unwrap();
    }
}

impl Drop for ChildServer {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// 进程在处理某一项的中途被强制终止：重启后续跑，每一项恰好处理一次，不留下临时文件。
///
/// Unix 上用命名管道让任务停在第 150 项、只写入一半字节，确认 CAS 临时文件已经创建（正处于该项中途）
/// 后再终止；Windows 上没有命名管道，在任务进行中终止（不保证正处于某一项中途）。
#[tokio::test]
async fn sigkill_mid_item_then_restart_processes_each_item_once() {
    const TOTAL: usize = 200;
    let dir = tempfile::tempdir().unwrap();
    let (data, root) = (dir.path().join("data"), dir.path().join("imports"));
    let batch = root.join("batch");
    for i in 0..TOTAL {
        write(&batch.join(format!("{i:03}.png")), &png(24, 24, i as u8));
    }
    #[cfg(unix)]
    let (blocked, blocker) = {
        let path = batch.join("150.png");
        (path.clone(), Blocker::new(&path))
    };

    let server = ChildServer::start(&data, &root);
    let job = server
        .call(
            Method::POST,
            "/api/imports/paths",
            Some(json!({"paths": [batch]})),
        )
        .await;
    let job_id = job["job_id"].as_str().unwrap().to_string();
    server
        .poll_job(&job_id, |j| !j["progress"]["total"].is_null())
        .await;

    #[cfg(unix)]
    let writer = {
        blocker.arm();
        let job = server.poll_job(&job_id, |j| processed(j) >= 150).await;
        assert_eq!(processed(&job), 150, "{job}");
        // 写入一半字节并保持写端打开：任务读到一半后阻塞在这一项上
        let bytes = png(24, 24, 250);
        let half = bytes[..bytes.len() / 2].to_vec();
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        let target = blocked.clone();
        let handle = std::thread::spawn(move || {
            use std::io::Write;
            let mut w = std::fs::OpenOptions::new()
                .write(true)
                .open(target)
                .unwrap();
            w.write_all(&half).unwrap();
            let _ = rx.recv(); // 进程被终止之后再关闭
        });
        let tmp = data.join("tmp").join("cas");
        let deadline = Instant::now() + Duration::from_secs(10);
        while std::fs::read_dir(&tmp).unwrap().count() == 0 {
            assert!(Instant::now() < deadline, "the item never started");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        (tx, handle, bytes)
    };
    #[cfg(not(unix))]
    server.poll_job(&job_id, |j| processed(j) >= 1).await;

    server.kill();

    #[cfg(unix)]
    {
        let (tx, handle, bytes) = writer;
        drop(tx);
        handle.join().unwrap();
        // 管道换回完整的文件，重启后这一项从头处理
        blocker.defuse(); // 已经由上面的写端放行
        let tmp_file = batch.join(".full.png");
        std::fs::write(&tmp_file, bytes).unwrap();
        std::fs::rename(&tmp_file, &blocked).unwrap();
        assert_eq!(
            std::fs::read_dir(data.join("tmp").join("cas"))
                .unwrap()
                .count(),
            1,
            "终止时留下了这一项的临时文件"
        );
    }

    let server = ChildServer::start(&data, &root);
    let job = server
        .poll_job(&job_id, |j| {
            j["status"] == "done" || j["status"] == "failed"
        })
        .await;
    assert_eq!(
        job["result"],
        json!({"kind": "import", "added": TOTAL, "duplicates": 0, "failed": 0}),
        "{job}"
    );
    let page = server
        .call(
            Method::POST,
            "/api/assets/query",
            Some(json!({"filter": {}, "limit": 1})),
        )
        .await;
    assert_eq!(page["total"], TOTAL);
    let sources: usize = {
        let items = server
            .call(
                Method::GET,
                &format!("/api/jobs/{job_id}/items?status=done&limit=1000"),
                None,
            )
            .await;
        items["items"].as_array().unwrap().len()
    };
    assert_eq!(sources, TOTAL);
    assert_eq!(
        std::fs::read_dir(data.join("tmp").join("cas"))
            .unwrap()
            .count(),
        0,
        "启动时清理了中断留下的临时文件"
    );
    server.kill();
}

/// 重启后旧会话失效，需要重新用 token 登录。
#[tokio::test]
async fn sessions_do_not_survive_restart() {
    async fn meta(s: &TestServer, cookie: &str) -> StatusCode {
        let rb = s.client.get(s.url("/api/meta")).header("cookie", cookie);
        s.send("/api/meta", rb).await.0
    }
    let mut server = TestServer::start().await;
    let cookie = server.login().await;
    assert_eq!(meta(&server, &cookie).await, StatusCode::OK);
    server.restart_with(|_| {}).await;
    assert_eq!(meta(&server, &cookie).await, StatusCode::UNAUTHORIZED);
    let cookie = server.login().await;
    assert_eq!(meta(&server, &cookie).await, StatusCode::OK);
    server.stop().await;
}

// ---------- B7：WebSocket ----------

fn is_type(e: &Value, t: &str) -> bool {
    e["type"] == t
}

#[tokio::test]
async fn websocket_events() {
    const FILES: usize = 40;
    let mut server = TestServer::start().await;
    let s = &server;

    // 握手的错误响应
    let (st, _) = s
        .send("/api/events", s.client.get(s.url("/api/events")))
        .await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);
    let (st, body) = s
        .send("/api/events", s.req(Method::GET, "/api/events"))
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST, "不是 WebSocket 握手");
    assert_eq!(body["error"]["code"], "invalid_request");
    assert_eq!(s.events(None).await.err(), Some(StatusCode::UNAUTHORIZED));
    let cookie = s.login().await;
    let mut events = s.events(Some(&cookie)).await.unwrap();

    // 导入：过程中收到 job.updated，结束后收到 assets.changed 与 library.changed
    let dir = s.import_root.join("ws");
    for i in 0..FILES {
        write(&dir.join(format!("{i:02}.png")), &png(96, 96, i as u8));
    }
    let started = Instant::now();
    let job_id = start_import(s, &dir).await;
    let is_done = |e: &Value| {
        is_type(e, "job.updated")
            && e["job"]["job_id"] == job_id.as_str()
            && e["job"]["status"] == "done"
    };
    let mut seen = events.collect_until(|seen| seen.iter().any(is_done)).await;
    let elapsed = started.elapsed();
    // 结束后的汇总事件（M2a：任务中带 ID 列表的事件同一任务至多每秒一条，汇总可能在上一批之后 1 秒才推送）
    while let Some(e) = events.next(Duration::from_millis(1500)).await {
        seen.push(e);
    }

    let job_events: Vec<&Value> = seen
        .iter()
        .filter(|e| is_type(e, "job.updated") && e["job"]["job_id"] == job_id.as_str())
        .collect();
    assert!(
        job_events.iter().any(|e| e["job"]["status"] == "running"),
        "导入过程中收到 running 状态的 job.updated: {seen:#?}"
    );
    let progress: Vec<u64> = job_events.iter().map(|e| processed(&e["job"])).collect();
    assert!(
        progress.windows(2).all(|w| w[0] <= w[1]),
        "进度单调: {progress:?}"
    );
    // 进度事件节流：TestServer 的间隔为 50ms（另有创建、开始、结束三条状态事件）
    let budget = elapsed.as_millis() as usize / 50 + 4;
    assert!(
        job_events.len() <= budget,
        "{} job.updated in {elapsed:?}",
        job_events.len()
    );

    // 结束时依次推送：任务最终状态、本次导入的全部资源、资源库计数、集合计数（智能集合可能变化）
    let n = seen.len();
    assert!(n >= 4, "{seen:#?}");
    let tail: Vec<&str> = seen[n - 4..]
        .iter()
        .map(|e| e["type"].as_str().unwrap())
        .collect();
    assert_eq!(
        tail,
        [
            "job.updated",
            "assets.changed",
            "library.changed",
            "collections.changed"
        ],
        "{seen:#?}"
    );
    assert!(is_done(&seen[n - 4]), "{seen:#?}");
    assert_eq!(
        seen[n - 4]["job"]["result"],
        json!({"kind": "import", "added": FILES, "duplicates": 0, "failed": 0})
    );
    let changed: BTreeSet<String> = seen[n - 3]["asset_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    let assets = s.assets(json!({})).await;
    assert_eq!(changed, ids_of(&assets), "结束时汇总本次导入的全部资源");

    // 移入回收站：assets.changed、library.changed、collections.changed（集合计数只算 active）
    let one = assets[0]["asset_id"].as_str().unwrap();
    s.post(
        "/api/assets/trash",
        "/api/assets/trash",
        json!({"selection": {"kind": "ids", "ids": [one]}}),
    )
    .await;
    let seen = events.collect_until(|seen| seen.len() >= 3).await;
    assert_eq!(
        seen,
        vec![
            json!({"type": "assets.changed", "asset_ids": [one]}),
            json!({"type": "library.changed"}),
            json!({"type": "collections.changed"}),
        ]
    );
    events.assert_quiet(Duration::from_millis(200)).await;

    // 集合变化：collections.changed
    s.post(
        "/api/collections",
        "/api/collections",
        json!({"name": "c", "kind": "manual"}),
    )
    .await;
    let seen = events.collect_until(|seen| !seen.is_empty()).await;
    assert_eq!(seen, vec![json!({"type": "collections.changed"})]);
    events.assert_quiet(Duration::from_millis(200)).await;

    // 握手的 Origin：必须与服务自身的来源完全一致，或主机在 allowed_hosts 中（错误响应按契约校验）
    for (origin, ok) in [
        (s.origin(), true),
        ("http://descrit.test:5555".to_string(), true), // allowed_hosts 中的主机
        (s.other_port_origin(), false),                 // 同一主机、不同端口
        (s.origin().replacen("http", "https", 1), false),
        (s.origin().replacen("127.0.0.1", "localhost", 1), false),
        ("http://evil.example".to_string(), false),
        ("null".to_string(), false),
    ] {
        let res = s.events_with_origin(Some(&cookie), Some(&origin)).await;
        match (ok, res) {
            (true, Ok(_)) => {}
            (false, Err(st)) => assert_eq!(st, StatusCode::FORBIDDEN, "{origin}"),
            (_, res) => panic!("{origin}: unexpected {:?}", res.err()),
        }
    }

    drop(events);
    server.stop().await;
}
