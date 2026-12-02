//! 模型目录的 `manifest.json`（`descrit.model.v1`）与没有 manifest 时的推断。
//!
//! 字段（未知字段一律视为 `manifest_invalid`）：
//!
//! | 字段 | 必填 | 没写时 |
//! | --- | --- | --- |
//! | `schema` | 是，`descrit.model.v1` | — |
//! | `task` | 是，`tagger` | — |
//! | `architecture` | 是，`wd14` | — |
//! | `name` | 否；写了就不能为空白 | 目录名 |
//! | `files.model.path` / `files.tags.path` | 否 | `model.onnx` / `selected_tags.csv` |
//! | `files.model.sha256` | 否；64 位十六进制 | 不校验模型文件 |
//! | `files.tags.sha256` | 否；64 位十六进制，扫描时校验 | 不校验标签表 |
//! | `thresholds` | 否；写了就要 `general` 与 `character`，都在 (0, 1) 内 | 0.35 / 0.85 |
//! | `verbatim` | 否；`wd14-kaomoji` 或 `none` | `wd14-kaomoji` |
//! | `source` | 否；`url`、`revision`、`license` 都可选 | 都为空 |
//!
//! 文件路径必须是以 `/` 分隔的相对路径，不含 `..`（`files::relative_path`），解析符号链接后仍须在模型目录内。

use std::path::PathBuf;

use descrit_app::{Thresholds, WD14_DEFAULT_THRESHOLDS};
use descrit_domain::VERBATIM_WD14_KAOMOJI;
use serde::Deserialize;

use crate::files::relative_path;

pub(crate) const MANIFEST_FILE: &str = "manifest.json";
pub(crate) const SCHEMA: &str = "descrit.model.v1";
pub(crate) const DEFAULT_MODEL_FILE: &str = "model.onnx";
pub(crate) const DEFAULT_TAGS_FILE: &str = "selected_tags.csv";
/// manifest 的大小上限（正常的 manifest 不到 1 KB）。
pub(crate) const MANIFEST_MAX_BYTES: u64 = 1024 * 1024;
const VERBATIM_NONE: &str = "none";

/// 模型目录的规格：manifest 中的值，或者 WD14 的默认值。
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ModelSpec {
    pub name: String,
    pub model_path: PathBuf,
    pub model_sha256: Option<String>,
    pub tags_path: PathBuf,
    pub tags_sha256: Option<String>,
    pub thresholds: Thresholds,
    /// verbatim 名单（`wd14-kaomoji`）；manifest 写 `none` 时为 None
    pub verbatim_list: Option<&'static str>,
    pub license: Option<String>,
    pub source_url: Option<String>,
}

impl ModelSpec {
    /// 没有 manifest 时按 WD14 的默认布局与阈值推断：name 取目录名，不校验 sha256。
    pub fn inferred(dir_name: &str) -> Self {
        Self {
            name: dir_name.to_string(),
            model_path: PathBuf::from(DEFAULT_MODEL_FILE),
            model_sha256: None,
            tags_path: PathBuf::from(DEFAULT_TAGS_FILE),
            tags_sha256: None,
            thresholds: WD14_DEFAULT_THRESHOLDS,
            verbatim_list: Some(VERBATIM_WD14_KAOMOJI),
            license: None,
            source_url: None,
        }
    }

    /// 严格解析 manifest。错误信息写进日志与 `ModelError` 的 message。
    pub fn parse(bytes: &[u8], dir_name: &str) -> Result<Self, String> {
        let m: Manifest =
            serde_json::from_slice(bytes).map_err(|e| format!("{MANIFEST_FILE}: {e}"))?;
        if m.schema != SCHEMA {
            return Err(format!(
                "{MANIFEST_FILE}: schema must be {SCHEMA:?}, got {:?}",
                m.schema
            ));
        }
        if m.task != "tagger" {
            return Err(format!(
                "{MANIFEST_FILE}: task must be \"tagger\", got {:?}",
                m.task
            ));
        }
        if m.architecture != "wd14" {
            return Err(format!(
                "{MANIFEST_FILE}: architecture must be \"wd14\", got {:?}",
                m.architecture
            ));
        }
        let name = match m.name {
            None => dir_name.to_string(),
            Some(n) if n.trim().is_empty() => {
                return Err(format!("{MANIFEST_FILE}: name must not be blank"));
            }
            Some(n) => n.trim().to_string(),
        };
        let files = m.files.unwrap_or_default();
        let (model_path, model_sha256) = file_ref(files.model, DEFAULT_MODEL_FILE, "files.model")?;
        let (tags_path, tags_sha256) = file_ref(files.tags, DEFAULT_TAGS_FILE, "files.tags")?;
        let thresholds = match m.thresholds {
            None => WD14_DEFAULT_THRESHOLDS,
            Some(t) => {
                for (key, v) in [("general", t.general), ("character", t.character)] {
                    if !(v.is_finite() && v > 0.0 && v < 1.0) {
                        return Err(format!(
                            "{MANIFEST_FILE}: thresholds.{key} must be in (0, 1), got {v}"
                        ));
                    }
                }
                Thresholds {
                    general: t.general,
                    character: t.character,
                }
            }
        };
        let verbatim_list = match m.verbatim.as_deref() {
            None | Some(VERBATIM_WD14_KAOMOJI) => Some(VERBATIM_WD14_KAOMOJI),
            Some(VERBATIM_NONE) => None,
            Some(other) => {
                return Err(format!(
                    "{MANIFEST_FILE}: verbatim must be {VERBATIM_WD14_KAOMOJI:?} or {VERBATIM_NONE:?}, got {other:?}"
                ));
            }
        };
        let source = m.source.unwrap_or_default();
        Ok(Self {
            name,
            model_path,
            model_sha256,
            tags_path,
            tags_sha256,
            thresholds,
            verbatim_list,
            license: source.license.filter(|s| !s.trim().is_empty()),
            source_url: source.url.filter(|s| !s.trim().is_empty()),
        })
    }
}

/// manifest 中 `files.model.sha256` 的值（小写），manifest 不合法时也尽量读出（只要求是 JSON）：判断模型目录是不是
/// 按内置清单安装的（docs/05 §6.2）。
pub(crate) fn declared_model_sha256(bytes: &[u8]) -> Option<String> {
    let v: serde_json::Value = serde_json::from_slice(bytes).ok()?;
    let s = v.get("files")?.get("model")?.get("sha256")?.as_str()?;
    (s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit())).then(|| s.to_ascii_lowercase())
}

fn file_ref(
    f: Option<FileRef>,
    default: &str,
    key: &str,
) -> Result<(PathBuf, Option<String>), String> {
    let f = f.unwrap_or_default();
    let path = match f.path.as_deref() {
        None => PathBuf::from(default),
        Some(p) => relative_path(p).map_err(|e| format!("{MANIFEST_FILE}: {key}.path: {e}"))?,
    };
    let sha256 = match f.sha256 {
        None => None,
        Some(s) if s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()) => {
            Some(s.to_ascii_lowercase())
        }
        Some(s) => {
            return Err(format!(
                "{MANIFEST_FILE}: {key}.sha256 must be 64 hexadecimal characters, got {s:?}"
            ));
        }
    };
    Ok((path, sha256))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: String,
    task: String,
    architecture: String,
    name: Option<String>,
    files: Option<Files>,
    thresholds: Option<ThresholdsJson>,
    verbatim: Option<String>,
    source: Option<Source>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Files {
    model: Option<FileRef>,
    tags: Option<FileRef>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct FileRef {
    path: Option<String>,
    sha256: Option<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ThresholdsJson {
    general: f64,
    character: f64,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Source {
    url: Option<String>,
    /// 只做格式校验（字符串），注册表不使用
    #[allow(dead_code)]
    revision: Option<String>,
    license: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// docs/05 §6.1 的示例。
    pub(crate) const EXAMPLE: &str = r#"{
      "schema": "descrit.model.v1",
      "name": "WD ViT Tagger v3",
      "task": "tagger",
      "architecture": "wd14",
      "files": {
        "model": { "path": "model.onnx", "sha256": "35F23693620B668F4D53FD3C62BF65E40AF739BC52C7EB0FBC49258B58D065B6" },
        "tags":  { "path": "selected_tags.csv" }
      },
      "thresholds": { "general": 0.35, "character": 0.85 },
      "verbatim": "wd14-kaomoji",
      "source": { "url": "https://huggingface.co/SmilingWolf/wd-vit-tagger-v3", "revision": "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f", "license": "apache-2.0" }
    }"#;

    #[test]
    fn parses_the_plan_example() {
        let spec = ModelSpec::parse(EXAMPLE.as_bytes(), "dir").unwrap();
        assert_eq!(spec.name, "WD ViT Tagger v3");
        assert_eq!(spec.model_path, PathBuf::from("model.onnx"));
        assert_eq!(
            spec.model_sha256.as_deref(),
            Some("35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6"),
            "sha256 统一为小写"
        );
        assert_eq!(spec.tags_path, PathBuf::from("selected_tags.csv"));
        assert_eq!(spec.tags_sha256, None);
        assert_eq!(spec.thresholds, WD14_DEFAULT_THRESHOLDS);
        assert_eq!(spec.verbatim_list, Some(VERBATIM_WD14_KAOMOJI));
        assert_eq!(spec.license.as_deref(), Some("apache-2.0"));
        assert_eq!(
            spec.source_url.as_deref(),
            Some("https://huggingface.co/SmilingWolf/wd-vit-tagger-v3")
        );
    }

    #[test]
    fn minimal_manifest_uses_defaults() {
        let spec = ModelSpec::parse(
            br#"{"schema":"descrit.model.v1","task":"tagger","architecture":"wd14","thresholds":{"general":0.5,"character":0.9},"verbatim":"none","files":{"tags":{"path":"sub/tags.csv"}}}"#,
            "my-model",
        )
        .unwrap();
        assert_eq!(spec.name, "my-model");
        assert_eq!(spec.model_path, PathBuf::from("model.onnx"));
        assert_eq!(spec.tags_path, std::path::Path::new("sub").join("tags.csv"));
        assert_eq!(
            spec.thresholds,
            Thresholds {
                general: 0.5,
                character: 0.9
            }
        );
        assert_eq!(spec.verbatim_list, None);
        assert_eq!(spec.license, None);
        assert_eq!(
            ModelSpec::inferred("x").verbatim_list,
            Some(VERBATIM_WD14_KAOMOJI)
        );
    }

    #[test]
    fn invalid_manifests() {
        let base = r#""schema":"descrit.model.v1","task":"tagger","architecture":"wd14""#;
        let cases = [
            ("not json".to_string(), "manifest.json"),
            (format!("{{{base},\"extra\":1}}"), "unknown field"),
            (
                r#"{"schema":"descrit.model.v2","task":"tagger","architecture":"wd14"}"#.into(),
                "schema",
            ),
            (
                r#"{"task":"tagger","architecture":"wd14"}"#.into(),
                "schema",
            ),
            (
                r#"{"schema":"descrit.model.v1","task":"captioner","architecture":"wd14"}"#.into(),
                "task",
            ),
            (
                r#"{"schema":"descrit.model.v1","task":"tagger","architecture":"joytag"}"#.into(),
                "architecture",
            ),
            (format!("{{{base},\"name\":\"  \"}}"), "name"),
            (
                format!("{{{base},\"thresholds\":{{\"general\":0,\"character\":0.5}}}}"),
                "thresholds.general",
            ),
            (
                format!("{{{base},\"thresholds\":{{\"general\":0.5,\"character\":1}}}}"),
                "thresholds.character",
            ),
            (
                format!("{{{base},\"thresholds\":{{\"general\":0.5}}}}"),
                "character",
            ),
            (format!("{{{base},\"verbatim\":\"other\"}}"), "verbatim"),
            (
                format!("{{{base},\"files\":{{\"model\":{{\"path\":\"../model.onnx\"}}}}}}"),
                "files.model.path",
            ),
            (
                format!("{{{base},\"files\":{{\"tags\":{{\"path\":\"/etc/passwd\"}}}}}}"),
                "files.tags.path",
            ),
            (
                format!("{{{base},\"files\":{{\"model\":{{\"sha256\":\"abc\"}}}}}}"),
                "files.model.sha256",
            ),
            (
                format!("{{{base},\"files\":{{\"model\":{{\"path\":\"m.onnx\",\"size\":1}}}}}}"),
                "unknown field",
            ),
            (
                format!("{{{base},\"source\":{{\"homepage\":\"x\"}}}}"),
                "unknown field",
            ),
        ];
        for (json, expected) in cases {
            let err = ModelSpec::parse(json.as_bytes(), "dir").unwrap_err();
            assert!(
                err.contains(expected),
                "{json}: {err:?} should mention {expected:?}"
            );
        }
    }
}
