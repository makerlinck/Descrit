//! 集合：手动集合（可嵌套）与智能集合。

use descrit_domain::{
    AssetFilter, AssetId, Collection, CollectionId, CollectionKind, would_create_cycle,
};

use crate::{App, AppError, AppResult, Event};

/// 集合的修改；字段为 None 表示不修改。`parent_id: Some(None)` 表示移到根级。
#[derive(Clone, Debug, Default)]
pub struct CollectionChange {
    pub name: Option<String>,
    pub parent_id: Option<Option<CollectionId>>,
    pub filter: Option<AssetFilter>,
}

impl App {
    pub fn create_collection(
        &self,
        name: String,
        kind: CollectionKind,
        parent_id: Option<CollectionId>,
        filter: Option<AssetFilter>,
    ) -> AppResult<CollectionId> {
        let id = CollectionId(self.ports.ids.ulid());
        let collection =
            Collection::new(id, name, kind, parent_id, filter, self.ports.clock.now())?;
        let mut tx = self.ports.store.begin()?;
        if let Some(parent) = parent_id
            && tx.collection(parent)?.is_none()
        {
            return Err(AppError::NotFound(format!("collection {parent}")));
        }
        tx.insert_collection(&collection)?;
        tx.commit()?;
        self.publish(Event::CollectionsChanged);
        Ok(id)
    }

    pub fn update_collection(&self, id: CollectionId, change: CollectionChange) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        let mut collection = tx
            .collection(id)?
            .ok_or_else(|| AppError::NotFound(format!("collection {id}")))?;
        if let Some(name) = change.name {
            collection.rename(name)?;
        }
        if let Some(filter) = change.filter {
            collection.set_filter(filter)?;
        }
        if let Some(parent) = change.parent_id {
            if let Some(parent) = parent {
                if tx.collection(parent)?.is_none() {
                    return Err(AppError::NotFound(format!("collection {parent}")));
                }
                if would_create_cycle(&tx.collection_parents()?, id, parent) {
                    return Err(AppError::Conflict(format!(
                        "cannot move collection {id} under itself or its descendant"
                    )));
                }
            }
            collection.parent_id = parent;
        }
        tx.update_collection(&collection)?;
        tx.commit()?;
        self.publish(Event::CollectionsChanged);
        Ok(())
    }

    /// 删除集合及其全部子集合；资源本身不受影响。
    pub fn delete_collection(&self, id: CollectionId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        if tx.collection(id)?.is_none() {
            return Err(AppError::NotFound(format!("collection {id}")));
        }
        tx.delete_collection(id)?;
        tx.commit()?;
        self.publish(Event::CollectionsChanged);
        Ok(())
    }

    /// 加入手动集合，返回新加入的数量。
    pub fn add_collection_members(&self, id: CollectionId, assets: &[AssetId]) -> AppResult<u64> {
        let now = self.ports.clock.now();
        self.change_members(id, |tx| tx.add_members(id, assets, now))
    }

    /// 移出手动集合，返回实际移除的数量。
    pub fn remove_collection_members(
        &self,
        id: CollectionId,
        assets: &[AssetId],
    ) -> AppResult<u64> {
        self.change_members(id, |tx| tx.remove_members(id, assets))
    }

    fn change_members(
        &self,
        id: CollectionId,
        apply: impl FnOnce(&mut dyn crate::Tx) -> crate::StoreResult<Vec<AssetId>>,
    ) -> AppResult<u64> {
        let mut tx = self.ports.store.begin()?;
        let collection = tx
            .collection(id)?
            .ok_or_else(|| AppError::NotFound(format!("collection {id}")))?;
        if collection.kind != CollectionKind::Manual {
            return Err(AppError::Conflict(format!(
                "collection {id} is a smart collection"
            )));
        }
        let changed = apply(tx.as_mut())?;
        tx.commit()?;
        let count = changed.len() as u64;
        if count > 0 {
            self.publish(Event::CollectionsChanged);
            self.publish(Event::assets_changed(changed));
        }
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Harness;

    #[test]
    fn nesting_rejects_cycles_and_missing_parents() {
        let h = Harness::new();
        let root = h
            .app
            .create_collection("根".into(), CollectionKind::Manual, None, None)
            .unwrap();
        let child = h
            .app
            .create_collection("子".into(), CollectionKind::Manual, Some(root), None)
            .unwrap();
        let grandchild = h
            .app
            .create_collection("孙".into(), CollectionKind::Manual, Some(child), None)
            .unwrap();

        let to = |p: Option<CollectionId>| CollectionChange {
            parent_id: Some(p),
            ..Default::default()
        };
        assert!(matches!(
            h.app.update_collection(root, to(Some(grandchild))),
            Err(AppError::Conflict(_))
        ));
        assert!(matches!(
            h.app.update_collection(root, to(Some(root))),
            Err(AppError::Conflict(_))
        ));
        let missing = CollectionId(ulid::Ulid(999));
        assert!(matches!(
            h.app.update_collection(root, to(Some(missing))),
            Err(AppError::NotFound(_))
        ));
        assert!(matches!(
            h.app
                .create_collection("x".into(), CollectionKind::Manual, Some(missing), None),
            Err(AppError::NotFound(_))
        ));

        h.app.update_collection(grandchild, to(None)).unwrap();
        assert_eq!(h.state().collections[&grandchild].parent_id, None);

        // 删除父集合时一并删除子集合
        h.app.delete_collection(root).unwrap();
        let state = h.state();
        assert!(!state.collections.contains_key(&child));
        assert!(state.collections.contains_key(&grandchild));
    }

    #[test]
    fn members_only_for_manual_collections() {
        let h = Harness::new();
        let a = h.seed_asset(1);
        let manual = h
            .app
            .create_collection("m".into(), CollectionKind::Manual, None, None)
            .unwrap();
        let smart = h
            .app
            .create_collection(
                "s".into(),
                CollectionKind::Smart,
                None,
                Some(AssetFilter::default()),
            )
            .unwrap();
        assert_eq!(
            h.app
                .add_collection_members(manual, std::slice::from_ref(&a))
                .unwrap(),
            1
        );
        assert_eq!(
            h.app
                .add_collection_members(manual, std::slice::from_ref(&a))
                .unwrap(),
            0,
            "已在集合中"
        );
        assert!(matches!(
            h.app
                .add_collection_members(smart, std::slice::from_ref(&a)),
            Err(AppError::Conflict(_))
        ));
        assert_eq!(
            h.app
                .remove_collection_members(manual, std::slice::from_ref(&a))
                .unwrap(),
            1
        );
        assert_eq!(
            h.app
                .remove_collection_members(manual, std::slice::from_ref(&a))
                .unwrap(),
            0
        );
    }

    #[test]
    fn filter_only_for_smart_collections() {
        let h = Harness::new();
        let manual = h
            .app
            .create_collection("m".into(), CollectionKind::Manual, None, None)
            .unwrap();
        let change = CollectionChange {
            filter: Some(AssetFilter::default()),
            ..Default::default()
        };
        assert!(matches!(
            h.app.update_collection(manual, change),
            Err(AppError::Invalid(_))
        ));
        assert!(matches!(
            h.app
                .create_collection("s".into(), CollectionKind::Smart, None, None),
            Err(AppError::Invalid(_))
        ));
    }
}
