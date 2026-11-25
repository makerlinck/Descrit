//! 注册表与 `Models` 端口的测试（不需要 ONNX Runtime）。查找运行库时不读环境变量、不看可执行文件目录，
//! 所以无论开发机上有没有设置 `ORT_DYLIB_PATH`，运行库都是缺失的。需要真实运行库的部分在 tests/real_model.rs。

use std::fs;
use std::path::{Path, PathBuf};
use std::time::Duration;

use descrit_app::{ManifestSource, ModelError, Models, TagCategory, WD14_DEFAULT_THRESHOLDS};
use descrit_domain::ModelProblem;

use crate::files::canonicalize;
use crate::{MlConfig, OrtModels};

const RATINGS: &str =
    "9999,general,9,1\n9998,sensitive,9,1\n9997,questionable,9,1\n9996,explicit,9,1\n";

fn tags_csv(body: &str) -> String {
    format!("tag_id,name,category,count\n{RATINGS}{body}")
}

struct Fixture {
    _tmp: tempfile::TempDir,
    root: PathBuf,
}

impl Fixture {
    fn new() -> Self {
        let tmp = tempfile::tempdir().unwrap();
        let root = canonicalize(tmp.path()).unwrap();
        fs::create_dir_all(root.join("models")).unwrap();
        Self { _tmp: tmp, root }
    }

    fn models(&self) -> PathBuf {
        self.root.join("models")
    }

    /// 一个 WD14 布局的模型目录：model.onnx（内容随意，扫描不读）与标签表。
    fn model(&self, id: &str, tags: &str) -> PathBuf {
        let dir = self.models().join(id);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("model.onnx"), b"not an onnx model").unwrap();
        fs::write(dir.join("selected_tags.csv"), tags).unwrap();
        dir
    }

    fn config(&self) -> MlConfig {
        let mut c = MlConfig::new(self.root.join("data"));
        c.models_dir = self.models();
        c
    }

    fn open(&self) -> OrtModels {
        OrtModels::open_with(self.config(), None, None)
    }
}

fn unavailable(err: ModelError) -> ModelProblem {
    match err {
        ModelError::Unavailable { problem, .. } => problem,
        other => panic!("expected Unavailable, got {other:?}"),
    }
}

/// 没有运行库：服务照常打开，注册表报告 runtime_missing，模型仍然列出，标签表照常可读，会话不可用，都不 panic。
#[test]
fn missing_runtime_is_a_status() {
    let f = Fixture::new();
    f.model("wd", &tags_csv("1,1girl,0,5\n"));
    let models = f.open();
    let reg = models.registry();
    assert_eq!(reg.runtime.problem, Some(ModelProblem::RuntimeMissing));
    assert!(!reg.runtime.available());
    assert_eq!(reg.runtime.active, None);
    assert!(reg.runtime.execution_providers.is_empty());
    assert_eq!(reg.runtime.library_path, None);
    let m = reg.get("wd").unwrap();
    assert_eq!(m.problem, None, "运行库的问题不记在模型上");
    assert_eq!(reg.problem(m), Some(ModelProblem::RuntimeMissing));
    assert_eq!(models.tag_table("wd").unwrap().tags.len(), 1);
    let err = models.session("wd").err().unwrap();
    assert_eq!(unavailable(err), ModelProblem::RuntimeMissing);
    assert!(matches!(
        models.session("nope").err().unwrap(),
        ModelError::NotFound(id) if id == "nope"
    ));
    assert!(matches!(
        models.tag_table("nope").unwrap_err(),
        ModelError::NotFound(_)
    ));
    assert!(models.unload_idle().is_empty());
    // 重新扫描时再找一次运行库（仍然没有）
    assert_eq!(
        models.rescan().runtime.problem,
        Some(ModelProblem::RuntimeMissing)
    );
}

/// 不可加载的运行库文件（放在 <data>/runtime/ 下）：runtime_incompatible，带上尝试加载的路径。
#[test]
fn unloadable_runtime_is_incompatible() {
    let f = Fixture::new();
    let lib = f
        .root
        .join("data")
        .join("runtime")
        .join(crate::RUNTIME_LIBRARY_NAME);
    fs::create_dir_all(lib.parent().unwrap()).unwrap();
    fs::write(&lib, b"not a library").unwrap();
    let reg = f.open().registry();
    assert_eq!(reg.runtime.problem, Some(ModelProblem::RuntimeIncompatible));
    assert_eq!(
        reg.runtime.library_path,
        Some(lib.to_string_lossy().into_owned())
    );
}

#[test]
fn registry_lists_valid_directories_in_order() {
    let f = Fixture::new();
    let csv = tags_csv("1,1girl,0,5\n");
    f.model("zeta", &csv);
    f.model("alpha-1.0_x", &csv);
    f.model("Upper", &csv); // 不符合 model_id
    f.model(".hidden", &csv);
    fs::write(f.models().join("loose-file"), b"x").unwrap();
    let models = f.open();
    let reg = models.registry();
    assert_eq!(reg.models_dir, f.models().to_string_lossy());
    let ids: Vec<&str> = reg.models.iter().map(|m| m.model_id.as_str()).collect();
    assert_eq!(ids, ["alpha-1.0_x", "zeta"]);

    let m = reg.get("zeta").unwrap();
    assert_eq!(m.manifest, ManifestSource::Inferred);
    assert_eq!(m.name, "zeta", "没有 manifest 时 name 取目录名");
    assert_eq!(m.path, f.models().join("zeta").to_string_lossy());
    assert_eq!(m.thresholds, WD14_DEFAULT_THRESHOLDS);
    assert_eq!(m.problem, None);
    assert_eq!(m.tag_count, Some(1));
    assert_eq!(m.sha256, None, "sha256 在首次加载时才计算");
    assert_eq!(m.input_size, None);
    assert!(!m.loaded);
    assert_eq!(m.license, None);
    assert_eq!(m.source_url, None);
    assert_eq!(
        m.tags_sha256.as_deref(),
        Some(crate::tags::sha256_hex(csv.as_bytes()).as_str())
    );

    // 新增的目录在重新扫描后出现，删除的消失
    f.model("beta", &csv);
    fs::remove_dir_all(f.models().join("zeta")).unwrap();
    let ids: Vec<String> = models
        .rescan()
        .models
        .into_iter()
        .map(|m| m.model_id)
        .collect();
    assert_eq!(ids, ["alpha-1.0_x", "beta"]);
}

#[test]
fn missing_models_directory_is_empty() {
    let f = Fixture::new();
    let mut config = f.config();
    config.models_dir = f.root.join("does-not-exist");
    let reg = OrtModels::open_with(config, None, None).registry();
    assert!(reg.models.is_empty());
    assert_eq!(
        reg.models_dir,
        f.root.join("does-not-exist").to_string_lossy()
    );
}

/// 符号链接的模型目录不注册；目录内指向目录外的文件视为缺失，指向目录内的可以用。
/// Windows 上创建符号链接需要开发者模式或管理员权限，做不到时跳过（见 `try_symlink`）。
#[test]
fn symlinks_cannot_escape() {
    use crate::test_util::try_symlink;
    let f = Fixture::new();
    let outside = f.root.join("outside");
    fs::create_dir_all(&outside).unwrap();
    fs::write(outside.join("model.onnx"), b"x").unwrap();
    fs::write(outside.join("selected_tags.csv"), tags_csv("")).unwrap();
    let dir = f.models().join("escape");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("selected_tags.csv"), tags_csv("")).unwrap();
    let inner = f.model("inner", &tags_csv("1,solo,0,1\n"));
    fs::rename(inner.join("model.onnx"), inner.join("real.onnx")).unwrap();
    if !try_symlink(&outside, &f.models().join("linked"))
        || !try_symlink(&outside.join("model.onnx"), &dir.join("model.onnx"))
        || !try_symlink(&inner.join("real.onnx"), &inner.join("model.onnx"))
    {
        return;
    }

    let reg = f.open().registry();
    assert!(reg.get("linked").is_none());
    assert_eq!(
        reg.get("escape").unwrap().problem,
        Some(ModelProblem::FileRejected),
        "指向目录外的符号链接：拒绝，不是缺失"
    );
    assert_eq!(reg.get("inner").unwrap().problem, None);
}

#[test]
fn manifest_file_is_parsed() {
    let f = Fixture::new();
    let dir = f.model("wd", &tags_csv("1,1girl,0,5\n2,hatsune_miku,4,3\n"));
    fs::create_dir(dir.join("sub")).unwrap();
    fs::rename(dir.join("model.onnx"), dir.join("sub").join("m.onnx")).unwrap();
    fs::write(
        dir.join("manifest.json"),
        r#"{
          "schema": "descrit.model.v1", "name": "WD ViT Tagger v3", "task": "tagger", "architecture": "wd14",
          "files": { "model": { "path": "sub/m.onnx", "sha256": "35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6" } },
          "thresholds": { "general": 0.4, "character": 0.9 },
          "source": { "url": "https://huggingface.co/SmilingWolf/wd-vit-tagger-v3", "license": "apache-2.0" }
        }"#,
    )
    .unwrap();
    let reg = f.open().registry();
    let m = reg.get("wd").unwrap();
    assert_eq!(m.problem, None);
    assert_eq!(m.manifest, ManifestSource::File);
    assert_eq!(m.name, "WD ViT Tagger v3");
    assert_eq!((m.thresholds.general, m.thresholds.character), (0.4, 0.9));
    assert_eq!(m.license.as_deref(), Some("apache-2.0"));
    assert_eq!(
        m.source_url.as_deref(),
        Some("https://huggingface.co/SmilingWolf/wd-vit-tagger-v3")
    );
    assert_eq!(m.tag_count, Some(2));
}

#[test]
fn model_problems() {
    let f = Fixture::new();
    let csv = tags_csv("1,1girl,0,5\n");
    let manifest = |dir: &Path, json: &str| fs::write(dir.join("manifest.json"), json).unwrap();
    let base = r#""schema":"descrit.model.v1","task":"tagger","architecture":"wd14""#;

    manifest(&f.model("bad-json", &csv), "{");
    manifest(
        &f.model("bad-schema", &csv),
        r#"{"schema":"x","task":"tagger","architecture":"wd14"}"#,
    );
    manifest(
        &f.model("unknown-field", &csv),
        &format!("{{{base},\"size\":3}}"),
    );
    manifest(
        &f.model("escape", &csv),
        &format!("{{{base},\"files\":{{\"tags\":{{\"path\":\"../other/selected_tags.csv\"}}}}}}"),
    );
    manifest(
        &f.model("absolute", &csv),
        &format!("{{{base},\"files\":{{\"model\":{{\"path\":\"/etc/hostname\"}}}}}}"),
    );
    manifest(
        &f.model("tags-sha", &csv),
        &format!(
            "{{{base},\"files\":{{\"tags\":{{\"sha256\":\"{}\"}}}}}}",
            "0".repeat(64)
        ),
    );
    fs::create_dir(f.model("manifest-dir", &csv).join("manifest.json")).unwrap();
    let no_model = f.model("no-model", &csv);
    fs::remove_file(no_model.join("model.onnx")).unwrap();
    let no_tags = f.model("no-tags", &csv);
    fs::remove_file(no_tags.join("selected_tags.csv")).unwrap();
    f.model("no-ratings", "tag_id,name,category,count\n1,1girl,0,5\n");
    f.model("bad-category", &tags_csv("1,1girl,7,5\n"));

    let models = f.open();
    let reg = models.registry();
    let problem = |id: &str| reg.get(id).unwrap_or_else(|| panic!("{id}")).problem;
    for id in [
        "bad-json",
        "bad-schema",
        "unknown-field",
        "escape",
        "absolute",
        "manifest-dir",
    ] {
        assert_eq!(problem(id), Some(ModelProblem::ManifestInvalid), "{id}");
        assert_eq!(reg.get(id).unwrap().manifest, ManifestSource::File, "{id}");
        assert_eq!(
            reg.get(id).unwrap().name,
            id,
            "{id}: manifest 无效时 name 取目录名"
        );
    }
    assert_eq!(problem("tags-sha"), Some(ModelProblem::ChecksumMismatch));
    assert_eq!(problem("no-model"), Some(ModelProblem::FilesMissing));
    assert_eq!(problem("no-tags"), Some(ModelProblem::FilesMissing));
    assert_eq!(problem("no-ratings"), Some(ModelProblem::TagsInvalid));
    assert_eq!(problem("bad-category"), Some(ModelProblem::TagsInvalid));
    assert_eq!(reg.get("no-tags").unwrap().tags_sha256, None);
    assert!(reg.get("no-ratings").unwrap().tags_sha256.is_some());
    assert_eq!(reg.get("no-ratings").unwrap().tag_count, None);

    // 模型自身的问题优先于运行库的问题
    for (id, p) in [
        ("bad-json", ModelProblem::ManifestInvalid),
        ("no-model", ModelProblem::FilesMissing),
        ("no-ratings", ModelProblem::TagsInvalid),
    ] {
        assert_eq!(unavailable(models.session(id).err().unwrap()), p, "{id}");
        assert_eq!(reg.problem(reg.get(id).unwrap()), Some(p), "{id}");
    }
    // 标签表能读就给出（模型文件缺失不影响），否则报告问题
    assert_eq!(models.tag_table("no-model").unwrap().tags.len(), 1);
    assert_eq!(
        unavailable(models.tag_table("no-tags").unwrap_err()),
        ModelProblem::FilesMissing
    );
    assert_eq!(
        unavailable(models.tag_table("no-ratings").unwrap_err()),
        ModelProblem::TagsInvalid
    );
}

/// 文件变化后，下一次使用（这里是 tag_table）按新文件重新扫描这一个模型，不必等重新扫描整个目录。
#[test]
fn changed_files_are_picked_up_on_use() {
    let f = Fixture::new();
    let dir = f.model("wd", &tags_csv("1,1girl,0,5\n"));
    let models = f.open();
    let first = models.tag_table("wd").unwrap();
    assert_eq!(first.tags.len(), 1);
    assert_eq!(models.tag_table("wd").unwrap(), first, "没有变化时结果相同");

    fs::write(
        dir.join("selected_tags.csv"),
        tags_csv("1,1girl,0,5\n2,\"hatsune, miku\",4,3\n3,>_<,0,1\n"),
    )
    .unwrap();
    let second = models.tag_table("wd").unwrap();
    assert_ne!(second.sha256, first.sha256);
    let tags: Vec<(&str, TagCategory, bool)> = second
        .tags
        .iter()
        .map(|t| (t.name.as_str(), t.category, t.verbatim))
        .collect();
    assert_eq!(
        tags,
        [
            ("1girl", TagCategory::General, false),
            ("hatsune miku", TagCategory::Character, false),
            (">_<", TagCategory::General, true),
        ]
    );
    let reg = models.registry();
    assert_eq!(reg.get("wd").unwrap().tag_count, Some(3));
    assert_eq!(
        reg.get("wd").unwrap().tags_sha256.as_ref(),
        Some(&second.sha256)
    );

    // 问题修好之后同样在使用时恢复
    fs::write(
        dir.join("selected_tags.csv"),
        "tag_id,name,category,count\n",
    )
    .unwrap();
    assert_eq!(
        unavailable(models.tag_table("wd").unwrap_err()),
        ModelProblem::TagsInvalid
    );
    fs::write(dir.join("selected_tags.csv"), tags_csv("1,solo,0,1\n")).unwrap();
    assert_eq!(models.tag_table("wd").unwrap().tags[0].name, "solo");
}

#[test]
fn config_defaults() {
    let c = MlConfig::new(PathBuf::from("/srv/descrit"));
    assert_eq!(c.models_dir, Path::new("/srv/descrit").join("models"));
    assert_eq!(c.execution_providers, ["cpu"]);
    assert_eq!(c.intra_threads, 0);
    assert_eq!(c.model_idle_unload, Duration::from_secs(600));
    assert_eq!(crate::min_onnxruntime_version(), "1.17");
}
