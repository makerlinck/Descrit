//! 资源与来源。

use serde::{Deserialize, Serialize};

use crate::{AssetId, DomainError, SourceId, Timestamp};

/// 支持的媒体格式。按文件头识别，扩展名不作数。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
pub enum MediaType {
    #[serde(rename = "image/jpeg")]
    Jpeg,
    #[serde(rename = "image/png")]
    Png,
    #[serde(rename = "image/webp")]
    Webp,
}

impl MediaType {
    /// 识别所需的文件头长度。
    pub const SNIFF_LEN: usize = 12;

    pub fn mime(self) -> &'static str {
        match self {
            Self::Jpeg => "image/jpeg",
            Self::Png => "image/png",
            Self::Webp => "image/webp",
        }
    }

    pub fn from_mime(mime: &str) -> Option<Self> {
        match mime {
            "image/jpeg" => Some(Self::Jpeg),
            "image/png" => Some(Self::Png),
            "image/webp" => Some(Self::Webp),
            _ => None,
        }
    }

    /// 按文件头识别格式；`head` 至少需要 [`Self::SNIFF_LEN`] 字节才能识别 WebP。
    pub fn sniff(head: &[u8]) -> Option<Self> {
        if head.starts_with(&[0xFF, 0xD8, 0xFF]) {
            Some(Self::Jpeg)
        } else if head.starts_with(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]) {
            Some(Self::Png)
        } else if head.len() >= 12 && &head[0..4] == b"RIFF" && &head[8..12] == b"WEBP" {
            Some(Self::Webp)
        } else {
            None
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetStatus {
    Active,
    Trashed,
}

impl AssetStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Trashed => "trashed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "active" => Some(Self::Active),
            "trashed" => Some(Self::Trashed),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetOrigin {
    Imported,
    Derived,
}

impl AssetOrigin {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Imported => "imported",
            Self::Derived => "derived",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "imported" => Some(Self::Imported),
            "derived" => Some(Self::Derived),
            _ => None,
        }
    }
}

/// 审核状态。M1 尚无基准，所有资源均为 `Empty`。
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewState {
    Empty,
    Draft,
    Derived,
    Sampled,
    Verified,
}

/// 新导入的资源。内容不可变；title 与 status 属于管理字段。
#[derive(Clone, Debug, PartialEq)]
pub struct Asset {
    pub id: AssetId,
    pub media: MediaType,
    pub byte_size: u64,
    /// EXIF 方向校正后
    pub width: u32,
    pub height: u32,
    pub origin: AssetOrigin,
    pub title: String,
    pub imported_at: Timestamp,
}

/// 来源记录。去重合并后，一个资源可以有多个来源。
#[derive(Clone, Debug, PartialEq)]
pub struct Source {
    pub id: SourceId,
    pub asset_id: AssetId,
    pub importer: String,
    pub original_name: String,
    pub original_path: Option<String>,
    pub fetched_at: Timestamp,
}

pub const IMPORTER_LOCAL: &str = "builtin:local";
pub const IMPORTER_UPLOAD: &str = "builtin:upload";

pub const TITLE_MAX_CHARS: usize = 200;

/// 默认标题：首个来源文件名去掉扩展名，超长时截断。
pub fn default_title(original_name: &str) -> String {
    let base = original_name
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or(original_name);
    let stem = match base.rfind('.') {
        Some(i) if i > 0 => &base[..i],
        _ => base,
    };
    stem.chars().take(TITLE_MAX_CHARS).collect()
}

/// 文本筛选用的大小写折叠（Unicode，`str::to_lowercase`）。写入时对标题与来源文件名折叠后存在单独的列，
/// 查询时对搜索词同样折叠，再做包含匹配；SQLite 的 LIKE 只对 ASCII 不区分大小写。
pub fn search_fold(s: &str) -> String {
    s.to_lowercase()
}

/// 校验手动修改的标题：1–200 个字符。
pub fn validate_title(title: &str) -> Result<(), DomainError> {
    let n = title.chars().count();
    if n == 0 || n > TITLE_MAX_CHARS {
        return Err(DomainError::Invalid(format!(
            "title must be 1..={TITLE_MAX_CHARS} characters"
        )));
    }
    Ok(())
}

/// EXIF 方向（1–8）校正后的宽高：5–8 表示旋转 90°/270°，宽高互换。
pub fn oriented_size(width: u32, height: u32, exif_orientation: u16) -> (u32, u32) {
    if (5..=8).contains(&exif_orientation) {
        (height, width)
    } else {
        (width, height)
    }
}

/// 缩略图尺寸：长边为 min(size, 原图长边)，不放大，保持宽高比，最短边至少 1 像素。
pub fn thumbnail_size(width: u32, height: u32, size: u32) -> (u32, u32) {
    let long = width.max(height);
    if long <= size {
        return (width, height);
    }
    let scale = |v: u32| -> u32 {
        let scaled = (u64::from(v) * u64::from(size) + u64::from(long) / 2) / u64::from(long);
        (scaled as u32).max(1)
    };
    if width >= height {
        (size, scale(height))
    } else {
        (scale(width), size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sniffs_by_magic_bytes() {
        assert_eq!(
            MediaType::sniff(&[0xFF, 0xD8, 0xFF, 0xE0, 0, 0, 0, 0, 0, 0, 0, 0]),
            Some(MediaType::Jpeg)
        );
        assert_eq!(
            MediaType::sniff(b"\x89PNG\r\n\x1a\n\0\0\0\x0d"),
            Some(MediaType::Png)
        );
        assert_eq!(
            MediaType::sniff(b"RIFF\x10\0\0\0WEBPVP8 "),
            Some(MediaType::Webp)
        );
        assert_eq!(MediaType::sniff(b"RIFF\x10\0\0\0WAVEfmt "), None);
        assert_eq!(MediaType::sniff(b"GIF89a......"), None);
        assert_eq!(MediaType::sniff(b""), None);
    }

    #[test]
    fn default_title_strips_dir_and_extension() {
        assert_eq!(default_title("rain/0412.png"), "0412");
        assert_eq!(default_title("a.b.jpg"), "a.b");
        assert_eq!(default_title(".hidden"), ".hidden");
        assert_eq!(default_title("noext"), "noext");
        assert_eq!(default_title(r"dir\file.webp"), "file");
        assert_eq!(
            default_title(&format!("{}.png", "x".repeat(300)))
                .chars()
                .count(),
            200
        );
    }

    #[test]
    fn title_validation() {
        assert!(validate_title("a").is_ok());
        assert!(validate_title("").is_err());
        assert!(validate_title(&"字".repeat(200)).is_ok());
        assert!(validate_title(&"字".repeat(201)).is_err());
    }

    #[test]
    fn orientation_swaps_dimensions() {
        assert_eq!(oriented_size(40, 20, 1), (40, 20));
        assert_eq!(oriented_size(40, 20, 3), (40, 20));
        for o in 5..=8 {
            assert_eq!(oriented_size(40, 20, o), (20, 40));
        }
    }

    #[test]
    fn thumbnail_never_upscales() {
        assert_eq!(thumbnail_size(100, 50, 256), (100, 50));
        assert_eq!(thumbnail_size(1024, 512, 256), (256, 128));
        assert_eq!(thumbnail_size(300, 1200, 256), (64, 256));
        assert_eq!(thumbnail_size(10_000, 1, 256), (256, 1));
    }
}
