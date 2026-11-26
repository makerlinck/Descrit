//! 导出布局（plans/M3-datasets.md §3.4.10；契约 `FolderExportParams`、`JsonlExportParams`）：一个产物写出哪些
//! 文件、文件名与 caption 文件的内容。写到哪里（服务器目录或 zip 流）由导出端口 `ExportSink` 决定。
//!
//! caption 文件的形式随产物格式：文本格式（M3 的 `tags`，以后的 `nl`、`mixed`）写文本文件，扩展名为
//! `caption_extension`；结构化格式（M4 的 `json`）写 `<asset_id>.json`，不受 `caption_extension` 影响。M3 只实现
//! 文本一支，但布局函数按格式区分。

use serde::Serialize;

use crate::{AssetId, ExportSpec, MediaType};

/// JSONL 导出的元数据文件（Hugging Face imagefolder）。
pub const JSONL_FILE: &str = "metadata.jsonl";

/// 产物的格式决定 caption 文件的形式。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum CaptionForm {
    /// 文本文件（tags；M4 的 nl、mixed）
    Text,
}

/// 要导出的一个产物（只含 ok 与 patched 的，按快照顺序）。
#[derive(Clone, Copy, Debug)]
pub struct ExportItem<'a> {
    pub asset_id: &'a AssetId,
    pub media: MediaType,
    /// 最终文本（编译结果或修补）
    pub text: &'a str,
    pub form: CaptionForm,
}

/// 一个要写出的文件。`path` 为相对于导出目录（或 zip 根）的路径，以 `/` 分隔。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExportFile {
    /// 原图，原样复制（不用硬链接，I5）
    Image { path: String, asset_id: AssetId },
    /// UTF-8、无 BOM、末尾不加换行
    Text { path: String, body: String },
}

impl ExportFile {
    pub fn path(&self) -> &str {
        match self {
            Self::Image { path, .. } | Self::Text { path, .. } => path,
        }
    }
}

/// 图片的文件名：`<asset_id>.<扩展名>`（按 mime：`.jpg` / `.png` / `.webp`）。
pub fn image_file_name(asset_id: &AssetId, media: MediaType) -> String {
    format!("{asset_id}{}", media.extension())
}

/// 一个产物写出的文件（`metadata.jsonl` 另由 [`jsonl_line`] 累积，在最后写出）。
pub fn item_files(spec: &ExportSpec, item: &ExportItem<'_>) -> Vec<ExportFile> {
    let image = image_file_name(item.asset_id, item.media);
    let mut out = Vec::new();
    match spec {
        ExportSpec::Folder {
            subdir,
            caption_extension,
            include_images,
        } => {
            let prefix = subdir.as_ref().map(|d| format!("{d}/")).unwrap_or_default();
            if *include_images {
                out.push(ExportFile::Image {
                    path: format!("{prefix}{image}"),
                    asset_id: item.asset_id.clone(),
                });
            }
            let caption = match item.form {
                CaptionForm::Text => format!("{}{}", item.asset_id, caption_extension.as_str()),
            };
            out.push(ExportFile::Text {
                path: format!("{prefix}{caption}"),
                body: item.text.to_string(),
            });
        }
        ExportSpec::Jsonl { include_images } => {
            if *include_images {
                out.push(ExportFile::Image {
                    path: image,
                    asset_id: item.asset_id.clone(),
                });
            }
        }
    }
    out
}

#[derive(Serialize)]
struct JsonlLine<'a> {
    file_name: &'a str,
    text: &'a str,
}

/// `metadata.jsonl` 的一行（含末尾的换行）：`{"file_name": "<asset_id>.<扩展名>", "text": "<caption>"}`。
/// 结构化格式（M4）以对象写入 text。
pub fn jsonl_line(item: &ExportItem<'_>) -> String {
    let file_name = image_file_name(item.asset_id, item.media);
    let mut line = match item.form {
        CaptionForm::Text => serde_json::to_string(&JsonlLine {
            file_name: &file_name,
            text: item.text,
        })
        .expect("jsonl line serializes"),
    };
    line.push('\n');
    line
}

/// zip 下载的文件名：「<数据集名> #<seq> <目标名>」按下载文件名规则的第 1–3、5 步清理，再加 `.zip`。
pub fn zip_file_name(dataset: &str, seq: u64, target: &str) -> String {
    let stem = crate::clean_file_stem(&format!("{dataset} #{seq} {target}"))
        .unwrap_or_else(|| format!("#{seq}"));
    format!("{stem}.zip")
}

/// 导出目录中写到一半的文件的临时名：同目录下的 `.<文件名>.<tag>.part`（`tag` 为导出的 ID，每个导出不同：同一目录
/// 不会有两个导出的临时文件互相覆盖，失败或取消时只清理本次导出的）。
pub fn temp_file_name(name: &str, tag: &str) -> String {
    format!(".{name}.{tag}.part")
}

/// 是否是 `tag` 这次导出的临时文件（相对路径的最后一段）。
pub fn is_temp_file_of(path: &str, tag: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    name.starts_with('.') && name.ends_with(&format!(".{tag}.part"))
}

/// 路径按词法规范化后的各段（导出根目录的检查，不读文件系统）：`.` 去掉、`..` 回退一段（回退到最前之上时为 None）。
/// `windows` 为 true 时 `\` 与 `/` 都是分隔符，去掉 `\\?\`（与 `\\?\UNC\`）前缀，各段不区分大小写（统一为小写），
/// 使 dunce 规范化过的根目录与请求中的路径可以比较。
pub fn lexical_path(path: &str, windows: bool) -> Option<Vec<String>> {
    let mut s = if windows {
        path.replace('\\', "/")
    } else {
        path.to_string()
    };
    if windows {
        if let Some(rest) = s.strip_prefix("//?/UNC/") {
            s = format!("//{rest}");
        } else if let Some(rest) = s.strip_prefix("//?/") {
            s = rest.to_string();
        }
    }
    let mut parts: Vec<String> = Vec::new();
    for part in s.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            p if windows => parts.push(p.to_lowercase()),
            p => parts.push(p.to_string()),
        }
    }
    Some(parts)
}

/// `path` 按词法是否在 `root` 之内（可以是 `root` 本身）。
pub fn path_within(root: &str, path: &str, windows: bool) -> bool {
    match (lexical_path(root, windows), lexical_path(path, windows)) {
        (Some(r), Some(p)) => p.len() >= r.len() && p[..r.len()] == r[..],
        _ => false,
    }
}

/// 两个路径相同或一个是另一个的上级（并发导出的冲突）。
pub fn paths_overlap(a: &str, b: &str, windows: bool) -> bool {
    path_within(a, b, windows) || path_within(b, a, windows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::CaptionExtension;

    fn asset() -> AssetId {
        AssetId::parse(&"ab".repeat(32)).unwrap()
    }

    /// 布局表：folder（子目录、扩展名、不含图片）与 jsonl（含与不含图片），caption 原样（不加换行、无 BOM）。
    #[test]
    fn layout_table() {
        let a = asset();
        let item = ExportItem {
            asset_id: &a,
            media: MediaType::Jpeg,
            text: "1girl, 雨, solo",
            form: CaptionForm::Text,
        };
        let id = a.as_str();
        let folder = |subdir: Option<&str>, ext, images| ExportSpec::Folder {
            subdir: subdir.map(str::to_string),
            caption_extension: ext,
            include_images: images,
        };
        assert_eq!(
            item_files(&folder(None, CaptionExtension::Txt, true), &item),
            vec![
                ExportFile::Image {
                    path: format!("{id}.jpg"),
                    asset_id: a.clone()
                },
                ExportFile::Text {
                    path: format!("{id}.txt"),
                    body: "1girl, 雨, solo".into()
                },
            ]
        );
        assert_eq!(
            item_files(
                &folder(Some("10_alice"), CaptionExtension::Caption, false),
                &item
            ),
            vec![ExportFile::Text {
                path: format!("10_alice/{id}.caption"),
                body: "1girl, 雨, solo".into()
            }]
        );
        let png = ExportItem {
            media: MediaType::Png,
            ..item
        };
        assert_eq!(
            item_files(
                &ExportSpec::Jsonl {
                    include_images: true
                },
                &png
            ),
            vec![ExportFile::Image {
                path: format!("{id}.png"),
                asset_id: a.clone()
            }]
        );
        assert!(
            item_files(
                &ExportSpec::Jsonl {
                    include_images: false
                },
                &png
            )
            .is_empty()
        );
        assert_eq!(
            jsonl_line(&ExportItem {
                media: MediaType::Webp,
                text: "a \"b\"\nc",
                ..item
            }),
            format!("{{\"file_name\":\"{id}.webp\",\"text\":\"a \\\"b\\\"\\nc\"}}\n")
        );
    }

    /// 导出根目录的词法检查（评审第 2、11 条）：Unix 与 Windows 风格的输入，`\\?\` 前缀、大小写、`..` 逃逸。
    #[test]
    fn lexical_path_checks() {
        assert!(path_within("/data/exports", "/data/exports", false));
        assert!(path_within("/data/exports", "/data/exports/a/./b", false));
        assert!(!path_within("/data/exports", "/data/exports-2/a", false));
        assert!(!path_within(
            "/data/exports",
            "/data/exports/../secret",
            false
        ));
        assert!(path_within("/data/exports", "/data/x/../exports/y", false));
        assert!(
            !path_within("/data/exports", "/Data/exports/y", false),
            "Unix 区分大小写"
        );
        assert_eq!(lexical_path("/../x", false), None);
        // Windows：dunce 规范化的根目录与带 \\?\ 前缀、不同大小写、正斜杠的请求路径
        let root = r"C:\Users\me\exports";
        assert!(path_within(root, r"\\?\C:\Users\me\exports\run1", true));
        assert!(path_within(root, r"c:\users\ME\Exports\a\b", true));
        assert!(path_within(root, "C:/Users/me/exports/a", true));
        assert!(!path_within(root, r"C:\Users\me\exports2", true));
        assert!(!path_within(root, r"C:\Users\me\exports\..\secret", true));
        assert!(!path_within(root, r"D:\Users\me\exports", true));
        assert!(path_within(
            r"\\server\share\out",
            r"\\?\UNC\server\share\out\x",
            true
        ));
        assert!(paths_overlap("/e/a", "/e/a/b", false));
        assert!(paths_overlap("/e/a/b", "/e/a", false));
        assert!(!paths_overlap("/e/a", "/e/ab", false));
        // 临时名
        let t = temp_file_name("x.png", "01ARZ3NDEKTSV4RRFFQ69G5FAV");
        assert_eq!(t, ".x.png.01ARZ3NDEKTSV4RRFFQ69G5FAV.part");
        assert!(is_temp_file_of(
            &format!("10_a/{t}"),
            "01ARZ3NDEKTSV4RRFFQ69G5FAV"
        ));
        assert!(!is_temp_file_of(
            &format!("10_a/{t}"),
            "01ARZ3NDEKTSV4RRFFQ69G5FAW"
        ));
        assert!(!is_temp_file_of("x.png", "01ARZ3NDEKTSV4RRFFQ69G5FAV"));
    }

    /// subdir 的清理（下载文件名规则的第 1–3、5 步）与 zip 文件名。
    #[test]
    fn subdir_and_zip_names() {
        let norm = |s: &str| {
            ExportSpec::Folder {
                subdir: Some(s.into()),
                caption_extension: CaptionExtension::Txt,
                include_images: true,
            }
            .normalize()
            .map(|spec| match spec {
                ExportSpec::Folder { subdir, .. } => subdir.unwrap(),
                _ => unreachable!(),
            })
        };
        assert_eq!(norm("10_alice").unwrap(), "10_alice");
        assert_eq!(norm(" a/b\\c ").unwrap(), "a_b_c");
        assert_eq!(norm("../x").unwrap(), ".._x");
        assert_eq!(norm("con").unwrap(), "_con");
        assert!(norm("..").is_err());
        assert!(norm(" . ").is_err());
        assert!(norm(&"x".repeat(101)).is_err());
        assert_eq!(zip_file_name("角色/A", 3, "booru"), "角色_A #3 booru.zip");
        assert_eq!(zip_file_name("CON", 1, "t"), "CON #1 t.zip");
    }
}
