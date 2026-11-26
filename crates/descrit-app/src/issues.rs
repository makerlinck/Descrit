//! 问题队列（M2b 计划 §3.4.2；契约 `listIssues`、`dismissIssues`、`resolveIssues`、`reopenIssues`）。
//!
//! **条件的维护集中在这里**：每个可能改变自动问题条件的用例，在自己的事务末尾把改动过的对象交给 [`sync`]，
//! 由它重新判断条件，按 `descrit_domain::condition_step` 打开或关闭 current 问题。条件只看存储中的当前数据，
//! 所以多交一些对象只是多读几行，不会算错；少交则会漏掉（服务端测试在每个 SQLite 场景结束时核对「current
//! 问题 ⇔ 条件成立」）。
//!
//! | 类型 | 主题 | 交给 sync 的用例 |
//! | --- | --- | --- |
//! | pending_proposals | 资源 | 人工提交、标注任务的每一项、直接拒绝提议、移入 / 移出回收站、dev-seed；批次的升级与撤销（批次工作包） |
//! | unknown_terms | 资源库词条 | 人工提交与自动填充（usage 变化的词条，含新建的）、`PATCH /api/terms`、unknown 的补全（参考词库的导入 / 启用 / 映射 / 排序 / 模型登记）、清空回收站；统一（统一工作包） |
//! | batch_failed | 批次 | 决定时由批次工作包用 [`open_manual`] 打开，没有自动条件 |
//! | batch_defects | 批次 | 批次工作包按批次的计数判断条件，经 [`apply_condition`] |
//! | patch_stale | 目标 × 资源 | 编译任务的每一步（有修补的资源）、修补的写入 / rebase / 丢弃、删除目标 / 构建 / 数据集 |
//!
//! 清空回收站时被清除资源的问题直接删除（`Tx::delete_issues_of`）。

use std::collections::BTreeSet;

use descrit_domain::{
    AssetId, ConditionStep, Issue, IssueId, IssueKind, IssueStatus, IssueSubject, TargetId, TermId,
    Timestamp, condition_step, pending_proposals_condition, unknown_terms_condition,
};

use crate::{App, AppResult, Event, IdGen, Tx};

/// 一次写入中可能改变了自动问题条件的对象。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IssueChanges {
    /// pending_proposals：状态、回收站或待审提议可能变化的资源
    pub assets: BTreeSet<AssetId>,
    /// unknown_terms：分类或 usage 可能变化的资源库词条
    pub terms: BTreeSet<TermId>,
    /// patch_stale：修补或它的 stale 可能变化的（目标，资源）
    pub patches: BTreeSet<(TargetId, AssetId)>,
}

impl IssueChanges {
    pub(crate) fn assets(assets: impl IntoIterator<Item = AssetId>) -> Self {
        Self {
            assets: assets.into_iter().collect(),
            ..Self::default()
        }
    }

    pub(crate) fn terms(terms: impl IntoIterator<Item = TermId>) -> Self {
        Self {
            terms: terms.into_iter().collect(),
            ..Self::default()
        }
    }

    pub(crate) fn patches(patches: impl IntoIterator<Item = (TargetId, AssetId)>) -> Self {
        Self {
            patches: patches.into_iter().collect(),
            ..Self::default()
        }
    }

    pub(crate) fn with_terms(mut self, terms: impl IntoIterator<Item = TermId>) -> Self {
        self.terms.extend(terms);
        self
    }
}

/// 问题的变化，用于事件（契约 `IssuesChangedEvent`）。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct IssueEffects {
    /// 有问题被打开、解决、忽略、重新打开或删除（推送 issues.changed）
    pub changed: bool,
    /// open 问题数变化了的资源（推送这些资源的 assets.changed 与 library.changed）
    pub assets: BTreeSet<AssetId>,
}

impl IssueEffects {
    fn record(&mut self, issue: &Issue, open_count_changed: bool) {
        self.changed = true;
        if open_count_changed && let IssueSubject::Asset(a) = &issue.subject {
            self.assets.insert(a.clone());
        }
    }
}

/// 打开问题需要的时间与 ID。
pub(crate) struct IssueClock<'a> {
    pub now: Timestamp,
    pub ids: &'a dyn IdGen,
}

/// 一次条件维护的结果。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Applied {
    Unchanged,
    /// 开了一个新的 open 问题
    Opened,
    /// open 的问题被解决（system）
    Resolved,
    /// dismissed 的问题不再是 current（状态不变，界面上看不到区别）
    Detached,
}

/// 自动问题的通用生命周期：`holds` 为该主题现在的条件，按 `condition_step` 打开新问题或关闭 current 问题。
/// 新问题的快照由 `snapshot` 给出（只在打开时调用）。批次工作包的 batch_defects 也经过这里。
pub(crate) fn apply_condition(
    tx: &mut dyn Tx,
    clock: &IssueClock<'_>,
    kind: IssueKind,
    subject: IssueSubject,
    holds: bool,
    snapshot: impl FnOnce() -> Option<String>,
) -> AppResult<Applied> {
    debug_assert!(kind.is_automatic(), "{kind:?} has no automatic condition");
    let current = tx.current_issue(kind, &subject)?;
    match condition_step(current.as_ref(), holds) {
        ConditionStep::Keep => Ok(Applied::Unchanged),
        ConditionStep::Open => {
            let issue = Issue::open(
                IssueId(clock.ids.ulid()),
                kind,
                subject,
                snapshot(),
                clock.now,
            );
            tx.insert_issue(&issue)?;
            Ok(Applied::Opened)
        }
        ConditionStep::Close => {
            let mut issue = current.expect("close needs a current issue");
            let was_open = issue.status == IssueStatus::Open;
            issue.condition_gone(clock.now);
            tx.update_issue(&issue)?;
            Ok(if was_open {
                Applied::Resolved
            } else {
                Applied::Detached
            })
        }
    }
}

/// 打开一个没有自动条件的问题（batch_failed：批次以 failed 决定时）。该主题已有 current 问题时不做任何事，
/// 返回 false。供批次工作包使用。
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn open_manual(
    tx: &mut dyn Tx,
    clock: &IssueClock<'_>,
    kind: IssueKind,
    subject: IssueSubject,
    snapshot: Option<String>,
) -> AppResult<bool> {
    debug_assert!(!kind.is_automatic(), "{kind:?} is maintained by sync");
    if tx.current_issue(kind, &subject)?.is_some() {
        return Ok(false);
    }
    tx.insert_issue(&Issue::open(
        IssueId(clock.ids.ulid()),
        kind,
        subject,
        snapshot,
        clock.now,
    ))?;
    Ok(true)
}

fn pending_proposals_hold(tx: &mut dyn Tx, asset: &AssetId) -> AppResult<bool> {
    let Some(b) = tx.baseline(asset)? else {
        return Ok(false);
    };
    // 先看状态，只有可能成立时才读待审提议数
    if !pending_proposals_condition(b.status, b.review_state, 1) {
        return Ok(false);
    }
    let pending = tx.pending_proposal_count(asset)?;
    Ok(pending_proposals_condition(
        b.status,
        b.review_state,
        pending,
    ))
}

fn unknown_terms_hold(tx: &mut dyn Tx, term: TermId) -> AppResult<bool> {
    let Some(t) = tx.term(term)? else {
        return Ok(false);
    };
    if !unknown_terms_condition(t.category, 1) {
        return Ok(false);
    }
    let usage = tx.term_usage(term)?;
    Ok(unknown_terms_condition(t.category, usage))
}

/// 按存储中的当前数据重新判断 `changes` 中各对象的自动问题条件（在调用方的事务中，写入之后、提交之前）。
pub(crate) fn sync(
    tx: &mut dyn Tx,
    clock: &IssueClock<'_>,
    changes: &IssueChanges,
) -> AppResult<IssueEffects> {
    let mut effects = IssueEffects::default();
    for asset in &changes.assets {
        let holds = pending_proposals_hold(tx, asset)?;
        let subject = IssueSubject::Asset(asset.clone());
        match apply_condition(
            tx,
            clock,
            IssueKind::PendingProposals,
            subject,
            holds,
            || None,
        )? {
            Applied::Opened | Applied::Resolved => {
                effects.changed = true;
                effects.assets.insert(asset.clone());
            }
            Applied::Detached | Applied::Unchanged => {}
        }
    }
    for term in &changes.terms {
        let holds = unknown_terms_hold(tx, *term)?;
        let subject = IssueSubject::Term(*term);
        match apply_condition(tx, clock, IssueKind::UnknownTerms, subject, holds, || None)? {
            Applied::Opened | Applied::Resolved => effects.changed = true,
            Applied::Detached | Applied::Unchanged => {}
        }
    }
    for (target, asset) in &changes.patches {
        let holds = tx.patch(*target, asset)?.is_some_and(|p| p.stale);
        let subject = IssueSubject::Patch(*target, asset.clone());
        let snapshot = if holds {
            patch_snapshot(tx, *target, asset)?
        } else {
            None
        };
        match apply_condition(tx, clock, IssueKind::PatchStale, subject, holds, || {
            snapshot
        })? {
            Applied::Opened | Applied::Resolved => effects.changed = true,
            Applied::Detached | Applied::Unchanged => {}
        }
    }
    // 批次的问题（batch_defects）由批次工作包在产生事后缺陷的提交与撤销中经 apply_condition 维护
    Ok(effects)
}

/// patch_stale 打开时的快照（`ref_json`）：数据集、目标与过期所在的运行。目标、数据集或运行被删除之后（问题被
/// 自动解决），读取时用这些值（契约 `PatchStaleIssue`）。
#[derive(serde::Serialize, serde::Deserialize)]
pub struct PatchStaleSnapshot {
    pub dataset_id: descrit_domain::DatasetId,
    pub dataset_name: String,
    pub target_name: String,
    pub run_id: descrit_domain::RunId,
    pub build_id: descrit_domain::BuildId,
    pub build_seq: u64,
}

fn patch_snapshot(tx: &mut dyn Tx, target: TargetId, asset: &AssetId) -> AppResult<Option<String>> {
    let Some(t) = tx.target(target)? else {
        return Ok(None);
    };
    let Some(d) = tx.dataset(t.dataset)? else {
        return Ok(None);
    };
    let Some(latest) = tx.latest_output(target, asset)? else {
        return Ok(None);
    };
    let Some(run) = tx.run(latest.run)? else {
        return Ok(None);
    };
    let Some(build) = tx.build(run.build)? else {
        return Ok(None);
    };
    Ok(Some(
        serde_json::to_string(&PatchStaleSnapshot {
            dataset_id: d.id,
            dataset_name: d.name,
            target_name: t.name,
            run_id: run.id,
            build_id: build.id,
            build_seq: build.seq,
        })
        .expect("snapshot serializes"),
    ))
}

/// 批量处理的问题（契约 `IssueSelection`）。
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IssueSelection {
    /// 显式 ID；不存在的忽略
    Ids(Vec<IssueId>),
    /// 状态为 `status`、类型在 `kinds` 中（为空时全部类型）的全部问题
    Filter {
        kinds: Vec<IssueKind>,
        status: IssueStatus,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Action {
    Dismiss,
    Reopen,
    Resolve,
}

impl Action {
    fn apply(self, issue: &mut Issue, now: Timestamp) -> bool {
        match self {
            Self::Dismiss => issue.dismiss(now),
            Self::Reopen => issue.reopen(now),
            Self::Resolve => issue.resolve(now),
        }
    }

    /// 按筛选选择时，只读可能转换的问题：状态不可能转换时不读，resolve 只读可以手动解决的类型。
    fn candidates(self, kinds: &[IssueKind], status: IssueStatus) -> Option<Vec<IssueKind>> {
        let applies = match self {
            Self::Dismiss => status == IssueStatus::Open,
            Self::Reopen => status == IssueStatus::Dismissed,
            Self::Resolve => status != IssueStatus::Resolved,
        };
        if !applies {
            return None;
        }
        match self {
            Self::Resolve => {
                let manual: Vec<IssueKind> = IssueKind::ALL
                    .into_iter()
                    .filter(|k| k.resolvable_by_hand() && (kinds.is_empty() || kinds.contains(k)))
                    .collect();
                (!manual.is_empty()).then_some(manual)
            }
            _ => Some(kinds.to_vec()),
        }
    }
}

impl App {
    fn issue_clock(&self) -> (Timestamp, &dyn IdGen) {
        (self.ports.clock.now(), self.ports.ids.as_ref())
    }

    /// 在调用方的事务中维护问题条件（见 [`sync`]）。
    pub(crate) fn sync_issues(
        &self,
        tx: &mut dyn Tx,
        changes: &IssueChanges,
    ) -> AppResult<IssueEffects> {
        let (now, ids) = self.issue_clock();
        sync(tx, &IssueClock { now, ids }, changes)
    }

    /// 问题变化的事件：issues.changed；open 问题数变化了的资源另推送 assets.changed 与 library.changed
    /// （`skip_assets` 为调用方自己已经推送了 assets.changed 的资源）。
    pub(crate) fn publish_issue_effects(&self, effects: &IssueEffects, skip_assets: &[AssetId]) {
        if !effects.changed {
            return;
        }
        self.publish(Event::IssuesChanged);
        let assets: Vec<AssetId> = effects
            .assets
            .iter()
            .filter(|a| !skip_assets.contains(a))
            .cloned()
            .collect();
        if !assets.is_empty() {
            self.publish(Event::assets_changed(assets));
            self.publish(Event::LibraryChanged);
        }
    }

    /// 忽略问题：只作用于 open 的问题。返回实际改变的数量。
    pub fn dismiss_issues(&self, selection: &IssueSelection) -> AppResult<u64> {
        self.issue_action(selection, Action::Dismiss)
    }

    /// 重新打开已忽略的问题：自动问题只有在条件仍成立（current）时，batch_failed 一律可以。返回实际改变的数量。
    pub fn reopen_issues(&self, selection: &IssueSelection) -> AppResult<u64> {
        self.issue_action(selection, Action::Reopen)
    }

    /// 手动标为已解决：只作用于没有自动解决条件的问题（batch_failed）的 open 或 dismissed。返回实际改变的数量。
    pub fn resolve_issues(&self, selection: &IssueSelection) -> AppResult<u64> {
        self.issue_action(selection, Action::Resolve)
    }

    /// 三个动作共用：一个事务内处理选择中的全部问题（筛选选择同样），只改变可以转换的。
    fn issue_action(&self, selection: &IssueSelection, action: Action) -> AppResult<u64> {
        let now = self.ports.clock.now();
        let mut tx = self.ports.store.begin()?;
        let candidates = match selection {
            IssueSelection::Ids(ids) => {
                let mut seen = BTreeSet::new();
                let mut out = Vec::with_capacity(ids.len());
                for id in ids {
                    if seen.insert(*id)
                        && let Some(i) = tx.issue(*id)?
                    {
                        out.push(i);
                    }
                }
                out
            }
            IssueSelection::Filter { kinds, status } => match action.candidates(kinds, *status) {
                Some(kinds) => tx.issues_with_status(&kinds, *status)?,
                None => Vec::new(),
            },
        };
        let mut effects = IssueEffects::default();
        let mut count = 0;
        for mut issue in candidates {
            let was_open = issue.status == IssueStatus::Open;
            if action.apply(&mut issue, now) {
                tx.update_issue(&issue)?;
                count += 1;
                effects.record(&issue, was_open != (issue.status == IssueStatus::Open));
            }
        }
        tx.commit()?;
        self.publish_issue_effects(&effects, &[]);
        Ok(count)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Harness;
    use descrit_domain::BatchId;

    /// 没有自动条件的问题：打开一次，已有 current 问题时不重复打开（批次工作包的 batch_failed）。
    #[test]
    fn manual_issues_open_once_and_resolve_by_hand() {
        let h = Harness::new();
        let batch = IssueSubject::Batch(BatchId(ulid::Ulid(77)));
        let mut tx = h.app.ports.store.begin().unwrap();
        let (now, ids) = h.app.issue_clock();
        let clock = IssueClock { now, ids };
        let snapshot = Some(r#"{"pass_rate":0.5}"#.to_string());
        assert!(
            open_manual(
                tx.as_mut(),
                &clock,
                IssueKind::BatchFailed,
                batch.clone(),
                snapshot.clone()
            )
            .unwrap()
        );
        assert!(!open_manual(tx.as_mut(), &clock, IssueKind::BatchFailed, batch, None).unwrap());
        tx.commit().unwrap();
        let issue = h.state().issues.values().next().unwrap().clone();
        assert_eq!(issue.ref_json, snapshot);
        let ids = IssueSelection::Ids(vec![issue.id]);
        assert_eq!(h.app.dismiss_issues(&ids).unwrap(), 1);
        assert_eq!(
            h.app.reopen_issues(&ids).unwrap(),
            1,
            "batch_failed 一律可以重新打开"
        );
        assert_eq!(h.app.dismiss_issues(&ids).unwrap(), 1);
        assert_eq!(
            h.app.resolve_issues(&ids).unwrap(),
            1,
            "dismissed 也可以手动解决"
        );
        assert_eq!(h.app.resolve_issues(&ids).unwrap(), 0);
        assert_eq!(
            h.app.reopen_issues(&ids).unwrap(),
            0,
            "resolved 不能重新打开"
        );
        let s = h.state();
        let done = &s.issues[&issue.id];
        assert_eq!(
            (done.status, done.current, done.resolved_by),
            (
                IssueStatus::Resolved,
                false,
                Some(descrit_domain::ResolvedBy::Human)
            )
        );
        assert!(h.events().contains(&Event::IssuesChanged));
    }
}
