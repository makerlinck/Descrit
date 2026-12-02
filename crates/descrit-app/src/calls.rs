//! 调用记录中发送的图像（docs/05 §6.5）：记录不保存图像本身，按资源的原图与记录的预处理参数（解码时的长边、
//! 这一步的长边上限）重新生成，与记录的 SHA-256 比较。调用记录的读取走查询。

use descrit_domain::{CallId, CallStep, sha256_of};

use crate::{App, AppError, AppResult};

/// 重新生成的图像。
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RegeneratedImage {
    pub jpeg: Vec<u8>,
    /// 与当时发送的字节完全相同
    pub matches: bool,
}

impl App {
    /// 调用记录不存在（含 id 不合法）、下标超出记录的图像、资源已被清除：NotFound。资源在回收站中时照常生成。
    pub fn call_image(&self, call_id: &str, index: u32) -> AppResult<RegeneratedImage> {
        let not_found = || AppError::NotFound(format!("image {index} of call {call_id}"));
        let id = CallId::parse(call_id).map_err(|_| not_found())?;
        let (record, media) = {
            let mut tx = self.ports.store.begin()?;
            let Some(record) = tx.annotation_call(id)? else {
                return Err(not_found());
            };
            let Some((media, _)) = tx.asset_media(&record.asset_id)? else {
                return Err(not_found());
            };
            (record, media)
        };
        let image = record
            .images
            .iter()
            .find(|i| i.index == index)
            .ok_or_else(not_found)?;
        // 与标注时相同的预处理：解码（按 EXIF 方向校正、缩小到解码长边），再由这一步的适配器编码
        let path = self.ports.cas.path(&record.asset_id);
        let decoded = self
            .ports
            .decoder
            .decode_scaled(&path, media, record.decode_edge)
            .map_err(|e| AppError::Internal(format!("cannot decode the original image: {e}")))?;
        let jpeg = match record.step {
            CallStep::Region => self.ports.region.encode_image(&decoded, image.max_edge),
            CallStep::Description => self.ports.llm.encode_image(&decoded, image.max_edge),
        }
        .map_err(|e| AppError::Internal(format!("cannot encode the image: {e}")))?;
        let matches = sha256_of(&jpeg) == image.sha256;
        Ok(RegeneratedImage { jpeg, matches })
    }
}
