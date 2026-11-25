//! 资源的管理字段：标题、回收站。

use descrit_domain::{AssetId, AssetStatus, validate_title};

use crate::{App, AppError, AppResult, Event};

impl App {
    pub fn set_asset_title(&self, id: &AssetId, title: &str) -> AppResult<()> {
        validate_title(title)?;
        let mut tx = self.ports.store.begin()?;
        if !tx.set_asset_title(id, title)? {
            return Err(AppError::NotFound(format!("asset {id}")));
        }
        tx.commit()?;
        self.publish(Event::assets_changed(vec![id.clone()]));
        Ok(())
    }

    /// 移入回收站：只作用于 active 的资源，返回实际移动的数量。
    pub fn trash_assets(&self, ids: &[AssetId]) -> AppResult<u64> {
        self.move_assets(ids, AssetStatus::Active, AssetStatus::Trashed)
    }

    /// 从回收站恢复：只作用于 trashed 的资源，返回实际恢复的数量。
    pub fn restore_assets(&self, ids: &[AssetId]) -> AppResult<u64> {
        self.move_assets(ids, AssetStatus::Trashed, AssetStatus::Active)
    }

    fn move_assets(&self, ids: &[AssetId], from: AssetStatus, to: AssetStatus) -> AppResult<u64> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let changed = tx.set_asset_status(ids, from, to, now)?;
        tx.commit()?;
        let count = changed.len() as u64;
        if count > 0 {
            self.publish(Event::assets_changed(changed));
            self.publish(Event::LibraryChanged);
            self.publish(Event::CollectionsChanged);
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Harness;

    #[test]
    fn trash_and_restore_only_touch_matching_status() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        let b = h.seed_asset(2);
        assert_eq!(h.app.trash_assets(&[a.clone(), b.clone()]).unwrap(), 2);
        assert_eq!(
            h.app.trash_assets(std::slice::from_ref(&a)).unwrap(),
            0,
            "已在回收站"
        );
        assert_eq!(h.app.restore_assets(std::slice::from_ref(&a)).unwrap(), 1);
        assert_eq!(h.app.restore_assets(std::slice::from_ref(&a)).unwrap(), 0);
        assert_eq!(h.state().assets[&b].1, AssetStatus::Trashed);
        assert!(h.events().contains(&Event::LibraryChanged));
    }

    #[test]
    fn title_must_be_valid_and_asset_must_exist() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        h.app.set_asset_title(&a, "新标题").unwrap();
        assert_eq!(h.state().assets[&a].0.title, "新标题");
        assert!(matches!(
            h.app.set_asset_title(&a, ""),
            Err(AppError::Invalid(_))
        ));
        let missing = AssetId::parse(&"f".repeat(64)).unwrap();
        assert!(matches!(
            h.app.set_asset_title(&missing, "x"),
            Err(AppError::NotFound(_))
        ));
    }
}
