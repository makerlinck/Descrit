//! 内置清单（docs/05 §6.2）：可以自动获取的运行库与模型。随 Descrit 版本固定（版本、revision、大小与哈希），
//! 不跟随上游的最新版；只认这里的哈希，镜像与代理不影响校验。
//!
//! - 运行库：NuGet 包 `Microsoft.ML.OnnxRuntime`（CPU 版），整个包下载后核对 SHA-512（与 nuget.org 的
//!   `packageHash` 一致），再取出本平台的动态库并核对 SHA-256。本平台没有对应的包时清单中没有运行库项；
//! - 模型：Hugging Face 上 SmilingWolf 的 WD14 v3 标注模型，固定 revision，`model.onnx` 与 `selected_tags.csv`
//!   都核对 SHA-256。

use crate::runtime::RUNTIME_LIBRARY_NAME;

/// 运行库项的 ID。
pub(crate) const RUNTIME_ITEM: &str = "onnxruntime-cpu";

/// 一个要下载并核对 SHA-256 的文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FileSpec {
    pub name: String,
    pub size: u64,
    /// 小写十六进制
    pub sha256: String,
}

/// 运行库项：NuGet 包与从中取出的动态库。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RuntimeSpec {
    pub item_id: String,
    pub name: String,
    pub version: String,
    /// 包在 flat container 中的相对路径（`<id>/<version>/<id>.<version>.nupkg`）
    pub package_path: String,
    /// 包的文件名（任务项与 staging 中的文件名）
    pub package_file: String,
    pub package_size: u64,
    /// 包的 SHA-512（base64，与 NuGet 的 packageHash 一致）
    pub package_sha512: String,
    /// 包内动态库的路径（`runtimes/<rid>/native/<文件名>`）
    pub entry: String,
    /// 动态库（安装后的文件名为平台默认文件名）
    pub library: FileSpec,
    /// 托管目录名（`<data>/runtime/managed/<dir>/`）
    pub dir: String,
    pub license: String,
    pub homepage: String,
}

/// 模型项：Hugging Face 仓库中固定 revision 的两个文件。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ModelSpec {
    /// 清单项 ID，也是安装后的 model_id
    pub item_id: String,
    pub name: String,
    /// 上游仓库（`<owner>/<name>`）
    pub repo: String,
    pub revision: String,
    pub model: FileSpec,
    pub tags: FileSpec,
    pub license: String,
    pub recommended: bool,
}

impl ModelSpec {
    /// 上游仓库页面（manifest 的 source.url 与 CatalogItem.homepage，不随所选来源变化）。
    pub fn homepage(&self) -> String {
        format!("https://huggingface.co/{}", self.repo)
    }

    /// `<endpoint>/<repo>/resolve/<revision>/<file>`（会重定向到 CDN）。
    pub fn url(&self, endpoint: &str, file: &str) -> String {
        format!(
            "{}/{}/resolve/{}/{file}",
            endpoint.trim_end_matches('/'),
            self.repo,
            self.revision
        )
    }

    pub fn files(&self) -> [&FileSpec; 2] {
        [&self.model, &self.tags]
    }
}

impl RuntimeSpec {
    /// `<flat container>/<package_path>`。
    pub fn url(&self, source: &str) -> String {
        format!("{}/{}", source.trim_end_matches('/'), self.package_path)
    }
}

/// 清单：本平台的运行库项（可能没有）与模型项（按清单顺序）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Catalog {
    pub runtime: Option<RuntimeSpec>,
    pub models: Vec<ModelSpec>,
}

const ORT_VERSION: &str = "1.32.0";
const ORT_PACKAGE_SIZE: u64 = 184_391_411;
const ORT_PACKAGE_SHA512: &str =
    "fj2P9s5o2s5MvwwdDiCF4frwXUJed1gLh1wb0igCUnonbrvfoHMmAFtaj9atgYbBflcQtE3FQ6zGv/s75FQEsQ==";

/// 本平台在包中的 RID、动态库大小与 SHA-256。
#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
const ORT_NATIVE: Option<(&str, u64, &str)> = Some((
    "linux-x64",
    34_824_680,
    "4213d6d8c42ac4754865849cb139d31fc39127db6a326babf90bbc81a6eb52fc",
));
#[cfg(all(target_os = "linux", target_arch = "aarch64"))]
const ORT_NATIVE: Option<(&str, u64, &str)> = Some((
    "linux-arm64",
    27_165_936,
    "fd1db07c49cb1ad11370ef4393a405eef959fa9622fb5b2880f85d025757e719",
));
#[cfg(all(windows, target_arch = "x86_64"))]
const ORT_NATIVE: Option<(&str, u64, &str)> = Some((
    "win-x64",
    20_602_168,
    "348c3d29d6995eee37e3451825eaddb7ea7400be3afda6ca2286b12bc775f042",
));
#[cfg(all(windows, target_arch = "aarch64"))]
const ORT_NATIVE: Option<(&str, u64, &str)> = Some((
    "win-arm64",
    19_053_920,
    "d9db6113549a3bd1eae55dbcb96bd95ee1f35c2823f39a42972664abab6517d2",
));
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
const ORT_NATIVE: Option<(&str, u64, &str)> = Some((
    "osx-arm64",
    47_622_768,
    "21ff304871400e846a30c8a1165d15173add56598afb45f98227e2dfc716a497",
));
#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    all(windows, any(target_arch = "x86_64", target_arch = "aarch64")),
    all(target_os = "macos", target_arch = "aarch64"),
)))]
const ORT_NATIVE: Option<(&str, u64, &str)> = None;

/// 三个模型共用的标签表。
const TAGS_SIZE: u64 = 308_468;
const TAGS_SHA256: &str = "298633d94d0031d2081c0893f29c82eab7f0df00b08483ba8f29d1e979441217";

/// (item_id, name, revision, model.onnx 大小, model.onnx SHA-256, 推荐)
const MODELS: [(&str, &str, &str, u64, &str, bool); 3] = [
    (
        "wd-vit-tagger-v3",
        "WD ViT Tagger v3",
        "7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f",
        378_536_310,
        "35f23693620b668f4d53fd3c62bf65e40af739bc52c7eb0fbc49258b58d065b6",
        true,
    ),
    (
        "wd-swinv2-tagger-v3",
        "WD SwinV2 Tagger v3",
        "627aef95638667ddcaa3ac8ae625e88ea5b02f51",
        467_460_978,
        "e6774bff34d43bd49f75a47db4ef217dce701c9847b546523eb85ff6dbba1db1",
        false,
    ),
    (
        "wd-eva02-large-tagger-v3",
        "WD EVA02-Large Tagger v3",
        "b25b82a03f7282e41aa2f257a52c7583b710bd1c",
        1_260_435_999,
        "9e768793060c7939b277ccb382783e8670e8a042d29d77aa736be0c8cc898bfc",
        false,
    ),
];

impl Catalog {
    /// 内置清单（本平台）。
    pub fn builtin() -> Self {
        let runtime = ORT_NATIVE.map(|(rid, size, sha256)| {
            let id = "microsoft.ml.onnxruntime";
            RuntimeSpec {
                item_id: RUNTIME_ITEM.into(),
                name: "ONNX Runtime (CPU)".into(),
                version: ORT_VERSION.into(),
                package_path: format!("{id}/{ORT_VERSION}/{id}.{ORT_VERSION}.nupkg"),
                package_file: format!("{id}.{ORT_VERSION}.nupkg"),
                package_size: ORT_PACKAGE_SIZE,
                package_sha512: ORT_PACKAGE_SHA512.into(),
                entry: format!("runtimes/{rid}/native/{RUNTIME_LIBRARY_NAME}"),
                library: FileSpec {
                    name: RUNTIME_LIBRARY_NAME.into(),
                    size,
                    sha256: sha256.into(),
                },
                dir: format!("onnxruntime-{ORT_VERSION}-cpu"),
                license: "MIT".into(),
                homepage: format!(
                    "https://www.nuget.org/packages/Microsoft.ML.OnnxRuntime/{ORT_VERSION}"
                ),
            }
        });
        let models = MODELS
            .iter()
            .map(
                |(id, name, revision, size, sha256, recommended)| ModelSpec {
                    item_id: (*id).into(),
                    name: (*name).into(),
                    repo: format!("SmilingWolf/{id}"),
                    revision: (*revision).into(),
                    model: FileSpec {
                        name: "model.onnx".into(),
                        size: *size,
                        sha256: (*sha256).into(),
                    },
                    tags: FileSpec {
                        name: "selected_tags.csv".into(),
                        size: TAGS_SIZE,
                        sha256: TAGS_SHA256.into(),
                    },
                    license: "apache-2.0".into(),
                    recommended: *recommended,
                },
            )
            .collect();
        Self { runtime, models }
    }

    pub fn model(&self, item_id: &str) -> Option<&ModelSpec> {
        self.models.iter().find(|m| m.item_id == item_id)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 清单中的值只能照搬上游核对过的值；这里防止误改（大小、哈希的格式与 URL 的形状）。
    #[test]
    fn builtin_catalog_shape() {
        let c = Catalog::builtin();
        assert_eq!(c.models.len(), 3);
        assert_eq!(
            c.models.iter().filter(|m| m.recommended).count(),
            1,
            "只推荐 wd-vit-tagger-v3"
        );
        let vit = c.model("wd-vit-tagger-v3").unwrap();
        assert_eq!(
            vit.url("https://hf-mirror.com/", "model.onnx"),
            "https://hf-mirror.com/SmilingWolf/wd-vit-tagger-v3/resolve/7f6b584d0bd3f55c4531f14ba3d4761b2bccdc0f/model.onnx"
        );
        assert_eq!(
            vit.homepage(),
            "https://huggingface.co/SmilingWolf/wd-vit-tagger-v3"
        );
        for m in &c.models {
            assert!(descrit_domain::valid_model_id(&m.item_id));
            assert_eq!(m.revision.len(), 40);
            for f in m.files() {
                assert_eq!(f.sha256.len(), 64);
                assert!(
                    f.sha256
                        .bytes()
                        .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                );
            }
        }
        if let Some(rt) = &c.runtime {
            assert_eq!(
                rt.url("https://api.nuget.org/v3-flatcontainer"),
                "https://api.nuget.org/v3-flatcontainer/microsoft.ml.onnxruntime/1.32.0/microsoft.ml.onnxruntime.1.32.0.nupkg"
            );
            assert_eq!(rt.package_sha512.len(), 88, "SHA-512 的 base64");
            assert!(rt.entry.ends_with(RUNTIME_LIBRARY_NAME));
            assert_eq!(rt.dir, "onnxruntime-1.32.0-cpu");
        }
        if cfg!(all(target_os = "linux", target_arch = "x86_64")) {
            assert_eq!(
                c.runtime.unwrap().entry,
                "runtimes/linux-x64/native/libonnxruntime.so"
            );
        }
    }
}
