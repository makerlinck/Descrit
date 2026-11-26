//! 问题队列（M2b 计划 §3.4.2；契约 `Issue`、`IssueKind`）：类型、主题、状态与状态转换。
//!
//! 每个问题针对一个主题（资源、资源库词条或抽检批次）。`current` 表示「open，或 dismissed 且条件仍成立」：
//! 同一类型同一主题至多一个 current 问题。自动问题的条件由服务端在每次可能改变它的写入之后重新判断：
//!
//! - 条件由假变真、且没有 current 问题时，开一个 open 问题；
//! - 条件由真变假：open 的问题变为 resolved（`resolved_by: system`）；dismissed 的问题保持 dismissed，
//!   `current` 置 0。条件再次出现时开一个**新**问题。
//!
//! 人的动作：dismiss（open → dismissed）、reopen（dismissed 且 current → open；batch_failed 一律可以）、
//! resolve（只对 batch_failed：open 或 dismissed → resolved，`resolved_by: human`）。

use std::fmt;

use serde::{Deserialize, Serialize};

use crate::{
    AssetId, AssetStatus, BatchId, IssueId, ReviewState, TargetId, TermCategory, TermId, Timestamp,
};

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueKind {
    /// active 资源的基准为 verified 或 sampled，且有待审提议（主题：资源）
    PendingProposals,
    /// 分类为 unknown、且 usage > 0 的资源库词条（主题：词条）
    UnknownTerms,
    /// 抽检批次未通过（主题：批次；决定时打开，之后没有自动条件）
    BatchFailed,
    /// 通过的批次事后缺陷过多（主题：批次；撤销时自动解决）
    BatchDefects,
    /// 目标上的修补过期：该目标最近一次编译了该资源的运行中，输入指纹不等于修补的基线指纹（主题：目标 × 资源）
    PatchStale,
}

impl IssueKind {
    pub const ALL: [IssueKind; 5] = [
        Self::PendingProposals,
        Self::UnknownTerms,
        Self::BatchFailed,
        Self::BatchDefects,
        Self::PatchStale,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::PendingProposals => "pending_proposals",
            Self::UnknownTerms => "unknown_terms",
            Self::BatchFailed => "batch_failed",
            Self::BatchDefects => "batch_defects",
            Self::PatchStale => "patch_stale",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }

    /// 条件由服务端维护：条件消失时自动解决（batch_failed 之外的三种）。
    pub fn is_automatic(self) -> bool {
        self != Self::BatchFailed
    }

    /// 可以手动标为已解决（契约 `resolveIssues`：没有自动解决条件的问题，M2b 中为 batch_failed）。
    pub fn resolvable_by_hand(self) -> bool {
        !self.is_automatic()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum IssueStatus {
    Open,
    Resolved,
    Dismissed,
}

impl IssueStatus {
    pub const ALL: [IssueStatus; 3] = [Self::Open, Self::Resolved, Self::Dismissed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Resolved => "resolved",
            Self::Dismissed => "dismissed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|k| k.as_str() == s)
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ResolvedBy {
    System,
    Human,
}

impl ResolvedBy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Human => "human",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "system" => Some(Self::System),
            "human" => Some(Self::Human),
            _ => None,
        }
    }
}

/// 问题的主题。存储为文本（`key`）：asset_id、term_id 的十进制、batch_id，或 `<target_id>/<asset_id>`。
#[derive(Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Debug)]
pub enum IssueSubject {
    Asset(AssetId),
    Term(TermId),
    Batch(BatchId),
    /// 某个目标上某个资源的修补（patch_stale）
    Patch(TargetId, AssetId),
}

impl IssueSubject {
    pub fn key(&self) -> String {
        match self {
            Self::Asset(a) => a.to_string(),
            Self::Term(t) => t.0.to_string(),
            Self::Batch(b) => b.to_string(),
            Self::Patch(t, a) => format!("{t}/{a}"),
        }
    }

    /// 按类型解析存储的文本；与类型不符时为 None。
    pub fn parse(kind: IssueKind, key: &str) -> Option<Self> {
        match kind {
            IssueKind::PendingProposals => AssetId::parse(key).ok().map(Self::Asset),
            IssueKind::UnknownTerms => TermId::parse(key).map(Self::Term),
            IssueKind::BatchFailed | IssueKind::BatchDefects => {
                BatchId::parse(key).ok().map(Self::Batch)
            }
            IssueKind::PatchStale => {
                let (t, a) = key.split_once('/')?;
                Some(Self::Patch(
                    TargetId::parse(t).ok()?,
                    AssetId::parse(a).ok()?,
                ))
            }
        }
    }

    /// 主题与问题类型对应（pending_proposals ↔ 资源，unknown_terms ↔ 词条，batch_* ↔ 批次）。
    pub fn fits(&self, kind: IssueKind) -> bool {
        matches!(
            (kind, self),
            (IssueKind::PendingProposals, Self::Asset(_))
                | (IssueKind::UnknownTerms, Self::Term(_))
                | (
                    IssueKind::BatchFailed | IssueKind::BatchDefects,
                    Self::Batch(_)
                )
                | (IssueKind::PatchStale, Self::Patch(..))
        )
    }
}

impl fmt::Display for IssueSubject {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.key())
    }
}

/// 一个问题（存储行）。
#[derive(Clone, Debug, PartialEq)]
pub struct Issue {
    pub id: IssueId,
    pub kind: IssueKind,
    pub subject: IssueSubject,
    pub status: IssueStatus,
    /// open，或 dismissed 且条件仍成立
    pub current: bool,
    pub resolved_by: Option<ResolvedBy>,
    /// 打开时的快照（如 batch_failed 的合格率），JSON
    pub ref_json: Option<String>,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
    /// 解决或忽略的时间
    pub closed_at: Option<Timestamp>,
}

/// pending_proposals 的条件：active 资源的基准为 verified 或 sampled，且有待审提议（决定第 8 条：只针对已经
/// 由人确认的资源，draft 等状态的待审提议是正常的工作队列）。
pub fn pending_proposals_condition(status: AssetStatus, state: ReviewState, pending: u64) -> bool {
    status == AssetStatus::Active
        && matches!(state, ReviewState::Verified | ReviewState::Sampled)
        && pending > 0
}

/// unknown_terms 的条件：分类为 unknown、且被至少一个基准使用（含回收站中的资源；usage 的定义）。
pub fn unknown_terms_condition(category: TermCategory, usage: u64) -> bool {
    category == TermCategory::Unknown && usage > 0
}

/// 自动问题的条件在一次写入后应做的事。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConditionStep {
    /// 条件成立、没有 current 问题：开一个新问题
    Open,
    /// 条件不再成立、有 current 问题：解决它（open）或让它不再是 current（dismissed）
    Close,
    /// 不变
    Keep,
}

/// `current` 为该主题当前的 current 问题（没有时为 None），`holds` 为现在的条件。
pub fn condition_step(current: Option<&Issue>, holds: bool) -> ConditionStep {
    match (current, holds) {
        (None, true) => ConditionStep::Open,
        (Some(_), false) => ConditionStep::Close,
        _ => ConditionStep::Keep,
    }
}

impl Issue {
    /// 新的 open 问题。
    pub fn open(
        id: IssueId,
        kind: IssueKind,
        subject: IssueSubject,
        ref_json: Option<String>,
        now: Timestamp,
    ) -> Self {
        debug_assert!(subject.fits(kind), "{kind:?} / {subject:?}");
        Self {
            id,
            kind,
            subject,
            status: IssueStatus::Open,
            current: true,
            resolved_by: None,
            ref_json,
            created_at: now,
            updated_at: now,
            closed_at: None,
        }
    }

    /// 自动问题的条件消失：open → resolved（system）；dismissed 保持 dismissed、不再是 current，`updated_at`
    /// 不变（界面上看不到任何变化，也不推送事件）。返回是否改变。
    pub fn condition_gone(&mut self, now: Timestamp) -> bool {
        if !self.current {
            return false;
        }
        match self.status {
            IssueStatus::Open => {
                self.status = IssueStatus::Resolved;
                self.resolved_by = Some(ResolvedBy::System);
                self.closed_at = Some(now);
                self.updated_at = now;
            }
            IssueStatus::Dismissed => {}
            IssueStatus::Resolved => return false,
        }
        self.current = false;
        true
    }

    /// 忽略：只作用于 open 的问题（current 保持）。返回是否改变。
    pub fn dismiss(&mut self, now: Timestamp) -> bool {
        if self.status != IssueStatus::Open {
            return false;
        }
        self.status = IssueStatus::Dismissed;
        self.closed_at = Some(now);
        self.updated_at = now;
        true
    }

    /// 重新打开：只作用于 dismissed 的问题；自动问题只有在条件仍成立（current）时，batch_failed 一律可以。
    /// 返回是否改变。
    pub fn reopen(&mut self, now: Timestamp) -> bool {
        if self.status != IssueStatus::Dismissed || (self.kind.is_automatic() && !self.current) {
            return false;
        }
        self.status = IssueStatus::Open;
        self.current = true;
        self.closed_at = None;
        self.updated_at = now;
        true
    }

    /// 手动标为已解决：只对 batch_failed 的 open 或 dismissed 问题。返回是否改变。
    pub fn resolve(&mut self, now: Timestamp) -> bool {
        if !self.kind.resolvable_by_hand() || self.status == IssueStatus::Resolved {
            return false;
        }
        self.status = IssueStatus::Resolved;
        self.resolved_by = Some(ResolvedBy::Human);
        self.current = false;
        self.closed_at = Some(now);
        self.updated_at = now;
        true
    }

    /// 存储层的 CHECK（schema 4 `issues`）：open 一定是 current，resolved 一定不是；resolved 才有
    /// resolved_by；open 才没有 closed_at；主题与类型对应。违反时返回说明。
    pub fn check(&self) -> Result<(), String> {
        let ok = (self.status != IssueStatus::Open || self.current)
            && (self.status != IssueStatus::Resolved || !self.current)
            && ((self.status == IssueStatus::Resolved) == self.resolved_by.is_some())
            && ((self.status == IssueStatus::Open) == self.closed_at.is_none())
            && self.subject.fits(self.kind);
        if ok {
            Ok(())
        } else {
            Err(format!("CHECK constraint failed: issue {}", self.id))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ms: i64) -> Timestamp {
        Timestamp::from_unix_millis(1_795_581_060_000 + ms)
    }

    fn subject(kind: IssueKind) -> IssueSubject {
        match kind {
            IssueKind::PendingProposals => {
                IssueSubject::Asset(AssetId::parse(&"a".repeat(64)).unwrap())
            }
            IssueKind::UnknownTerms => IssueSubject::Term(TermId(7)),
            IssueKind::PatchStale => IssueSubject::Patch(
                TargetId(ulid::Ulid(5)),
                AssetId::parse(&"b".repeat(64)).unwrap(),
            ),
            _ => IssueSubject::Batch(BatchId(ulid::Ulid(9))),
        }
    }

    /// 起始状态：(status, current)。
    fn issue(kind: IssueKind, status: IssueStatus, current: bool) -> Issue {
        let mut i = Issue::open(IssueId(ulid::Ulid(1)), kind, subject(kind), None, t(0));
        match status {
            IssueStatus::Open => {}
            IssueStatus::Dismissed => {
                assert!(i.dismiss(t(1)));
            }
            IssueStatus::Resolved => {
                i.status = IssueStatus::Resolved;
                i.resolved_by = Some(ResolvedBy::System);
                i.closed_at = Some(t(1));
            }
        }
        i.current = current;
        i.check().unwrap();
        i
    }

    #[derive(Clone, Copy, Debug)]
    enum Action {
        Dismiss,
        Reopen,
        Resolve,
        ConditionGone,
    }

    /// 每种类型 × 每个合法的起始状态 × 每个动作 → 结果 (status, current, resolved_by)；None 表示不变。
    #[test]
    fn transition_table() {
        use Action::*;
        use IssueStatus::*;
        let starts = [
            (Open, true),
            (Dismissed, true),
            (Dismissed, false),
            (Resolved, false),
        ];
        for kind in IssueKind::ALL {
            let auto = kind.is_automatic();
            for (status, current) in starts {
                for action in [Dismiss, Reopen, Resolve, ConditionGone] {
                    let want: Option<(IssueStatus, bool, Option<ResolvedBy>)> =
                        match (action, status, current) {
                            (Dismiss, Open, _) => Some((Dismissed, true, None)),
                            (Dismiss, _, _) => None,
                            (Reopen, Dismissed, true) => Some((Open, true, None)),
                            // batch_failed 的 dismissed 一律可以重新打开
                            (Reopen, Dismissed, false) if !auto => Some((Open, true, None)),
                            (Reopen, _, _) => None,
                            (Resolve, Open | Dismissed, _) if !auto => {
                                Some((Resolved, false, Some(ResolvedBy::Human)))
                            }
                            (Resolve, _, _) => None,
                            (ConditionGone, Open, true) => {
                                Some((Resolved, false, Some(ResolvedBy::System)))
                            }
                            (ConditionGone, Dismissed, true) => Some((Dismissed, false, None)),
                            (ConditionGone, _, _) => None,
                        };
                    let mut i = issue(kind, status, current);
                    let before = i.clone();
                    let changed = match action {
                        Dismiss => i.dismiss(t(5)),
                        Reopen => i.reopen(t(5)),
                        Resolve => i.resolve(t(5)),
                        ConditionGone => i.condition_gone(t(5)),
                    };
                    let ctx = format!("{kind:?} {status:?}/{current} {action:?}");
                    match want {
                        None => {
                            assert!(!changed, "{ctx}");
                            assert_eq!(i, before, "{ctx}");
                        }
                        Some((s, c, by)) => {
                            assert!(changed, "{ctx}");
                            assert_eq!((i.status, i.current, i.resolved_by), (s, c, by), "{ctx}");
                            // 条件消失时 dismissed 的问题只是不再是 current：看得到的字段（含 updated_at）都不变
                            if matches!((action, s), (ConditionGone, Dismissed)) {
                                assert_eq!(i.updated_at, before.updated_at, "{ctx}");
                            } else {
                                assert_eq!(i.updated_at, t(5), "{ctx}");
                            }
                            assert_eq!(i.created_at, t(0), "{ctx}");
                            i.check().unwrap_or_else(|e| panic!("{ctx}: {e}"));
                            match s {
                                Open => assert_eq!(i.closed_at, None, "{ctx}"),
                                // 条件消失时 dismissed 保持原来的忽略时间
                                Dismissed if matches!(action, ConditionGone) => {
                                    assert_eq!(i.closed_at, before.closed_at, "{ctx}")
                                }
                                _ => assert_eq!(i.closed_at, Some(t(5)), "{ctx}"),
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn condition_tables() {
        use AssetStatus::*;
        use ReviewState::*;
        for status in [Active, Trashed] {
            for state in [Empty, Draft, Derived, Sampled, Verified] {
                for pending in [0, 1, 3] {
                    let want =
                        status == Active && matches!(state, Verified | Sampled) && pending > 0;
                    assert_eq!(
                        pending_proposals_condition(status, state, pending),
                        want,
                        "{status:?} {state:?} {pending}"
                    );
                }
            }
        }
        for category in TermCategory::ALL {
            for usage in [0, 1, 7] {
                assert_eq!(
                    unknown_terms_condition(category, usage),
                    category == TermCategory::Unknown && usage > 0,
                    "{category:?} {usage}"
                );
            }
        }
    }

    #[test]
    fn condition_step_table() {
        let open = issue(IssueKind::UnknownTerms, IssueStatus::Open, true);
        let dismissed = issue(IssueKind::UnknownTerms, IssueStatus::Dismissed, true);
        let cases = [
            (None, true, ConditionStep::Open),
            (None, false, ConditionStep::Keep),
            (Some(&open), true, ConditionStep::Keep),
            (Some(&open), false, ConditionStep::Close),
            (Some(&dismissed), true, ConditionStep::Keep),
            (Some(&dismissed), false, ConditionStep::Close),
        ];
        for (current, holds, want) in cases {
            assert_eq!(condition_step(current, holds), want, "{current:?} {holds}");
        }
    }

    #[test]
    fn kinds_subjects_and_checks() {
        for kind in IssueKind::ALL {
            assert_eq!(IssueKind::parse(kind.as_str()), Some(kind));
            let s = subject(kind);
            assert_eq!(IssueSubject::parse(kind, &s.key()), Some(s.clone()));
            for other in IssueKind::ALL {
                assert_eq!(
                    s.fits(other),
                    std::mem::discriminant(&subject(other)) == std::mem::discriminant(&s)
                );
            }
        }
        assert_eq!(
            IssueKind::ALL.map(|k| k.resolvable_by_hand()),
            [false, false, true, false, false]
        );
        assert_eq!(IssueSubject::parse(IssueKind::PatchStale, "x/y"), None);
        assert_eq!(IssueSubject::parse(IssueKind::UnknownTerms, "0"), None);
        assert_eq!(IssueSubject::parse(IssueKind::PendingProposals, "7"), None);
        for status in IssueStatus::ALL {
            assert_eq!(IssueStatus::parse(status.as_str()), Some(status));
        }
        // 违反 CHECK 的组合
        let mut bad = issue(IssueKind::UnknownTerms, IssueStatus::Open, true);
        bad.current = false;
        assert!(bad.check().is_err());
        let mut bad = issue(IssueKind::UnknownTerms, IssueStatus::Dismissed, true);
        bad.closed_at = None;
        assert!(bad.check().is_err());
        let mut bad = issue(IssueKind::UnknownTerms, IssueStatus::Open, true);
        bad.subject = subject(IssueKind::PendingProposals);
        assert!(bad.check().is_err());
    }
}
