//! 媒体文件：原图与缩略图（按需生成 512）。

use std::path::PathBuf;

use descrit_domain::AssetId;

use crate::{App, AppError, AppResult};

/// 允许的缩略图尺寸（长边像素）。
pub const THUMB_SIZES: [u32; 2] = [256, 512];

impl App {
    /// 原图在 CAS 中的路径。调用方负责先确认资源存在。
    pub fn original_path(&self, id: &AssetId) -> PathBuf {
        self.ports.cas.path(id)
    }

    /// 缩略图路径；缓存中没有时从原图生成。调用方负责先确认资源存在。
    pub fn thumbnail(&self, id: &AssetId, size: u32) -> AppResult<PathBuf> {
        if !THUMB_SIZES.contains(&size) {
            return Err(AppError::Invalid(format!(
                "unsupported thumbnail size {size}"
            )));
        }
        let src = self.ports.cas.path(id);
        self.ports
            .thumbs
            .ensure(id, &src, size)
            .map_err(|e| AppError::Internal(e.to_string()))
    }
}
