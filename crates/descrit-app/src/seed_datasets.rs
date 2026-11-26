//! 开发用：`dev-seed --datasets`（plans/M3-datasets.md §3.4.13）。在 `--review` 的数据上用两份预设建 profile，建一个以
//! 全部 active 资源为成员的数据集（「booru tags · 通用」目标）与一个 1 000 个成员的数据集（「角色 LoRA · booru」
//! 目标，绑定一个 seed 实体，不绑定触发词）。不建构建：构建在测量时经接口发起，走真实的任务路径。

use std::fmt;

use descrit_domain::compile::{Bindings, profile_presets};
use descrit_domain::{EntityKind, ExportSpec};

use crate::datasets::TargetCreate;
use crate::{App, AppError, AppResult};

/// `dev-seed --datasets` 写入的内容。
#[derive(Clone, Debug, Default)]
pub struct DatasetSeedReport {
    pub profiles: usize,
    /// (数据集名, 成员数)
    pub datasets: Vec<(String, usize)>,
}

impl fmt::Display for DatasetSeedReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "datasets: {} profiles", self.profiles)?;
        for (name, n) in &self.datasets {
            write!(f, ", {name} ({n} members)")?;
        }
        Ok(())
    }
}

/// 第二个数据集的成员数。
const SMALL_DATASET: usize = 1000;

impl App {
    pub fn dev_seed_datasets(&self) -> AppResult<DatasetSeedReport> {
        let mut report = DatasetSeedReport::default();
        let mut profiles = Vec::new();
        for p in profile_presets() {
            profiles.push(self.create_profile(p.name, &p.config.to_value())?);
            report.profiles += 1;
        }
        let (all, entity) = {
            let mut tx = self.ports.store.begin()?;
            let all = tx.active_asset_ids()?;
            let entity = tx
                .entity_named(EntityKind::Character, "seed_entity_0000")?
                .ok_or_else(|| {
                    AppError::Invalid("dev-seed --datasets needs --review (no seed entity)".into())
                })?;
            (all, entity.id)
        };
        let big = self.create_dataset("seed · 全部资源", None, &all)?;
        self.create_target(
            big,
            TargetCreate {
                name: "booru".into(),
                profile_id: profiles[0],
                profile_version: None,
                bindings: Bindings::new(),
                export: ExportSpec::default(),
            },
        )?;
        report.datasets.push(("seed · 全部资源".into(), all.len()));
        let few = &all[..all.len().min(SMALL_DATASET)];
        let small = self.create_dataset("seed · 角色", None, few)?;
        self.create_target(
            small,
            TargetCreate {
                name: "lora".into(),
                profile_id: profiles[1],
                profile_version: None,
                bindings: Bindings::from([("entity".to_string(), entity.to_string())]),
                export: ExportSpec::default(),
            },
        )?;
        report.datasets.push(("seed · 角色".into(), few.len()));
        Ok(report)
    }
}
