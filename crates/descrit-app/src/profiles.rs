//! 编译配置（profile）与不可变版本（契约 `/api/profiles*`；plans/M3-datasets.md §3.4.1）。

use descrit_domain::{PROFILE_NAME_MAX_CHARS, ProfileId, validate_name};
use serde_json::Value;

use crate::compile::normalize_config;
use crate::{
    App, AppError, AppResult, ConflictDetails, Event, ProfileRecord, ProfileVersionRecord,
};

impl App {
    /// 新建 profile（得到版本 1）。配置不合法时 400（details.pointer），名称已存在时 409。
    pub fn create_profile(&self, name: &str, config: &Value) -> AppResult<ProfileId> {
        let name = validate_name(name, PROFILE_NAME_MAX_CHARS, "name")?;
        let (_, json, hash) = normalize_config(config)?;
        let now = self.ports.clock.now();
        let id = ProfileId(self.ports.ids.ulid());
        let mut tx = self.ports.store.begin()?;
        if tx.profile_named(&name)?.is_some() {
            return Err(AppError::Conflict(format!(
                "profile name {name} already exists"
            )));
        }
        tx.insert_profile(&ProfileRecord {
            id,
            name,
            current_version: 1,
            created_at: now,
            updated_at: now,
        })?;
        tx.insert_profile_version(&ProfileVersionRecord {
            profile: id,
            version: 1,
            config_json: json,
            config_hash: hash,
            created_at: now,
        })?;
        tx.commit()?;
        for e in Event::profiles_changed([id]) {
            self.publish(e);
        }
        Ok(id)
    }

    /// 改名（不产生版本）。
    pub fn rename_profile(&self, id: ProfileId, name: &str) -> AppResult<()> {
        let name = validate_name(name, PROFILE_NAME_MAX_CHARS, "name")?;
        let mut tx = self.ports.store.begin()?;
        let mut p = tx
            .profile(id)?
            .ok_or_else(|| AppError::NotFound(format!("profile {id}")))?;
        if p.name == name {
            return Ok(());
        }
        if tx.profile_named(&name)?.is_some() {
            return Err(AppError::Conflict(format!(
                "profile name {name} already exists"
            )));
        }
        p.name = name;
        p.updated_at = self.ports.clock.now();
        tx.update_profile(&p)?;
        let datasets = tx.profile_datasets(id)?;
        tx.commit()?;
        self.publish_profile_change(id, datasets);
        Ok(())
    }

    /// 保存新版本：`expected_version` 不是当前版本时 409 `revision_conflict`；配置不合法时 400；规范化后与当前
    /// 版本相同（config_hash 相等）时不产生新版本，返回 false。
    pub fn save_profile_version(
        &self,
        id: ProfileId,
        config: &Value,
        expected_version: u32,
    ) -> AppResult<bool> {
        // 先校验配置（400），再比较版本（409）：契约 0e865cf
        let (_, json, hash) = normalize_config(config)?;
        let mut tx = self.ports.store.begin()?;
        let mut p = tx
            .profile(id)?
            .ok_or_else(|| AppError::NotFound(format!("profile {id}")))?;
        if expected_version != p.current_version {
            return Err(AppError::RevisionConflict {
                current: u64::from(p.current_version),
            });
        }
        let current = tx
            .profile_version(id, p.current_version)?
            .ok_or_else(|| AppError::Internal(format!("profile {id} has no current version")))?;
        if current.config_hash == hash {
            return Ok(false);
        }
        let now = self.ports.clock.now();
        p.current_version += 1;
        p.updated_at = now;
        tx.insert_profile_version(&ProfileVersionRecord {
            profile: id,
            version: p.current_version,
            config_json: json,
            config_hash: hash,
            created_at: now,
        })?;
        tx.update_profile(&p)?;
        let datasets = tx.profile_datasets(id)?;
        tx.commit()?;
        self.publish_profile_change(id, datasets);
        Ok(true)
    }

    /// 连同全部版本删除。被目标或编译运行引用时 409（details.target_id 或 details.run_id）。
    pub fn delete_profile(&self, id: ProfileId) -> AppResult<()> {
        let mut tx = self.ports.store.begin()?;
        tx.profile(id)?
            .ok_or_else(|| AppError::NotFound(format!("profile {id}")))?;
        match tx.profile_users(id)? {
            (Some(target), _) => {
                return Err(AppError::ConflictWith {
                    message: format!("profile {id} is used by target {target}"),
                    details: ConflictDetails::Target(target),
                });
            }
            (None, Some(run)) => {
                return Err(AppError::ConflictWith {
                    message: format!("profile {id} is used by compile run {run}"),
                    details: ConflictDetails::Run(run),
                });
            }
            (None, None) => {}
        }
        tx.delete_profile(id)?;
        tx.commit()?;
        for e in Event::profiles_changed([id]) {
            self.publish(e);
        }
        Ok(())
    }

    fn publish_profile_change(&self, id: ProfileId, datasets: Vec<descrit_domain::DatasetId>) {
        for e in Event::profiles_changed([id]) {
            self.publish(e);
        }
        for e in Event::datasets_changed(datasets) {
            self.publish(e);
        }
    }
}
