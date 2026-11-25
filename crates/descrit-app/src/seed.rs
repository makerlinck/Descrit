//! 开发用：写入合成资源行（不含文件），用于查询性能测试。

use descrit_domain::{
    Asset, AssetId, AssetOrigin, AssetStatus, IMPORTER_LOCAL, MediaType, Source, SourceId,
};

use crate::{App, AppError, AppResult};

/// 每个事务写入的行数。
const BATCH: u64 = 10_000;

impl App {
    /// 写入 `count` 个合成资源（每个带一条来源记录），约 5% 在回收站中。返回写入数量。
    pub fn dev_seed(&self, count: u64) -> AppResult<u64> {
        let now = self.ports.clock.now();
        let nonce = self.ports.ids.ulid().0;
        let mut rng = SplitMix64(nonce as u64 ^ (nonce >> 64) as u64);
        let mut written = 0u64;
        while written < count {
            let n = BATCH.min(count - written);
            let mut tx = self.ports.store.begin()?;
            let mut trashed = Vec::new();
            for i in written..written + n {
                let r = rng.next();
                let id = AssetId::parse(&format!("{:032x}{:032x}", nonce, u128::from(i)))
                    .map_err(|e| AppError::Internal(e.to_string()))?;
                let media = [MediaType::Jpeg, MediaType::Png, MediaType::Webp][(r % 3) as usize];
                let width = 256 + (r >> 8) as u32 % 3840;
                let height = 256 + (r >> 24) as u32 % 3840;
                // 导入时间分布在过去两年内
                let imported_at = now.add_millis(-(((r >> 32) % (2 * 365 * 86_400)) as i64 * 1000));
                let name = format!(
                    "seed/{:02}/img_{i:07}.{}",
                    i % 100,
                    ["jpg", "png", "webp"][(r % 3) as usize]
                );
                tx.insert_asset(&Asset {
                    id: id.clone(),
                    media,
                    byte_size: 20_000 + (r >> 40) % 8_000_000,
                    width,
                    height,
                    origin: AssetOrigin::Imported,
                    title: descrit_domain::default_title(&name),
                    imported_at,
                })?;
                tx.insert_source(&Source {
                    id: SourceId(self.ports.ids.ulid()),
                    asset_id: id.clone(),
                    importer: IMPORTER_LOCAL.to_string(),
                    original_name: name,
                    original_path: None,
                    fetched_at: imported_at,
                })?;
                if r.is_multiple_of(20) {
                    trashed.push(id);
                }
            }
            tx.set_asset_status(&trashed, AssetStatus::Active, AssetStatus::Trashed, now)?;
            tx.commit()?;
            written += n;
        }
        Ok(written)
    }
}

/// 确定性的伪随机数（只用于生成测试数据）。
struct SplitMix64(u64);

impl SplitMix64 {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
}

#[cfg(test)]
mod tests {
    use crate::testing::Harness;
    use descrit_domain::AssetStatus;

    #[test]
    fn seeds_rows_without_files() {
        let h = Harness::new();
        assert_eq!(h.app.dev_seed(250).unwrap(), 250);
        let state = h.state();
        assert_eq!(state.assets.len(), 250);
        assert_eq!(state.sources.len(), 250);
        assert!(state.cas.is_empty());
        assert!(
            state
                .assets
                .values()
                .any(|(_, s)| *s == AssetStatus::Trashed)
        );
        assert_eq!(h.app.dev_seed(10).unwrap(), 10, "再次写入不冲突");
    }
}
