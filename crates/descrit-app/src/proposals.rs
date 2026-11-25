//! 提议：不提交基准，直接拒绝条目。

use descrit_domain::{ProposalId, ProposalStatus};

use crate::{App, AppError, AppResult, Event};

impl App {
    /// 直接拒绝提议的条目：`keys` 为 None 时拒绝全部 open 条目；不存在的 key 为 400，已不是 open 的条目忽略；
    /// 提议不是 pending 时 409。不改变基准，不产生修订。
    pub fn reject_proposal(&self, id: ProposalId, keys: Option<Vec<String>>) -> AppResult<()> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let mut proposal = tx
            .proposal(id)?
            .ok_or_else(|| AppError::NotFound(format!("proposal {id}")))?;
        if proposal.status != ProposalStatus::Pending {
            return Err(AppError::Conflict(format!(
                "proposal {id} is {}",
                proposal.status.as_str()
            )));
        }
        let changed = proposal.reject(keys.as_deref(), "keys")?;
        proposal.settle(now);
        if changed {
            tx.update_proposal(&proposal)?;
        }
        tx.commit()?;
        if changed {
            let asset = proposal.asset_id;
            self.publish(Event::proposals_changed(vec![asset.clone()]));
            self.publish(Event::assets_changed(vec![asset]));
            self.publish(Event::LibraryChanged);
        }
        Ok(())
    }
}
