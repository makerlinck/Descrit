//! 抽检批次（M2b 计划 §3.4.1；契约 `ReviewBatch`、`createReviewBatch`、`decideReviewBatch`）：入批条件、
//! 确定性抽样、结论、可否决定与结果、升级与撤销的资格、事后缺陷的阈值。

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::{AssetId, AssetStatus, BatchId, CommitKind, DomainError, ReviewState};

/// 一个批次的成员上限（契约 `createReviewBatch`：超过时 400）。
pub const MAX_BATCH_MEMBERS: usize = 100_000;
/// 批次标题的长度上限（字符）。
pub const BATCH_TITLE_MAX_CHARS: usize = 120;
/// 抽样种子的长度上限（字符）。
pub const SAMPLE_SEED_MAX_CHARS: usize = 64;
/// 打开 batch_defects 问题至少需要的事后缺陷数。
pub const MIN_DEFECTS: u64 = 3;

/// 契约 `ReviewBatchStatus`。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchStatus {
    Open,
    Passed,
    Failed,
    Cancelled,
    Revoked,
}

impl BatchStatus {
    pub const ALL: [BatchStatus; 5] = [
        Self::Open,
        Self::Passed,
        Self::Failed,
        Self::Cancelled,
        Self::Revoked,
    ];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Open => "open",
            Self::Passed => "passed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// 契约 `BatchVerdict`：抽中成员的结论。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchVerdict {
    Pending,
    Pass,
    Fixed,
}

impl BatchVerdict {
    pub const ALL: [BatchVerdict; 3] = [Self::Pending, Self::Pass, Self::Fixed];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Pass => "pass",
            Self::Fixed => "fixed",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// 未抽中成员在批次通过后的结果（契约 `ReviewBatchMember.promotion`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Promotion {
    /// 升为 sampled
    Promoted,
    /// 入批后被修改、状态变化或不再 active，没有升级
    Skipped,
    /// 升级之后在撤销时回到 draft
    Revoked,
}

impl Promotion {
    pub const ALL: [Promotion; 3] = [Self::Promoted, Self::Skipped, Self::Revoked];

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Promoted => "promoted",
            Self::Skipped => "skipped",
            Self::Revoked => "revoked",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|v| v.as_str() == s)
    }
}

/// 决定的结果（契约 `ReviewBatch.outcome_if_decided`）。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum BatchOutcome {
    Passed,
    Failed,
}

impl BatchOutcome {
    pub fn status(self) -> BatchStatus {
        match self {
            Self::Passed => BatchStatus::Passed,
            Self::Failed => BatchStatus::Failed,
        }
    }
}

/// 选择中的资源不能入批的原因（契约 `ReviewBatchPreview.skipped` 的三类）。同时满足多个时按
/// inactive → in_open_batch → state 的顺序只计一次。
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum EntrySkip {
    /// 不是 active
    Inactive,
    /// 已是某个 open 批次的成员
    InOpenBatch,
    /// 审核状态不是 draft / derived
    State,
}

/// 入批条件：status=active、审核状态为 draft 或 derived、不在任何 open 批次中。满足时为 None。
pub fn entry_skip(
    status: AssetStatus,
    state: ReviewState,
    in_open_batch: bool,
) -> Option<EntrySkip> {
    if status != AssetStatus::Active {
        Some(EntrySkip::Inactive)
    } else if in_open_batch {
        Some(EntrySkip::InOpenBatch)
    } else if !matches!(state, ReviewState::Draft | ReviewState::Derived) {
        Some(EntrySkip::State)
    } else {
        None
    }
}

/// 抽样键：`sha256(sample_seed ‖ asset_id)`（种子与 asset_id 的 UTF-8 字节直接相连）。按它的十六进制（即字节）
/// 升序排序。
pub fn sample_key(seed: &str, asset: &AssetId) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(seed.as_bytes());
    h.update(asset.as_str().as_bytes());
    h.finalize().into()
}

/// 抽中的数量：`k = max(1, ceil(n × sample_rate))`，n 为 0 时为 0。sample_rate 按十进制理解：乘积只因二进制表示
/// 而略大于整数时（如 100 × 0.07 = 7.000000000000001）不进位。
pub fn sample_count(n: usize, rate: f64) -> usize {
    if n == 0 {
        return 0;
    }
    let exact = n as f64 * rate;
    let k = (exact * (1.0 - 1e-12)).ceil() as usize;
    k.clamp(1, n)
}

/// 成员按抽样键升序的名次：返回 `assets` 的下标，第 i 个是名次 i 的成员。键相同（不会发生）时按 asset_id。
pub fn sample_order(seed: &str, assets: &[AssetId]) -> Vec<usize> {
    let keys: Vec<[u8; 32]> = assets.iter().map(|a| sample_key(seed, a)).collect();
    let mut order: Vec<usize> = (0..assets.len()).collect();
    order.sort_by(|&a, &b| {
        keys[a]
            .cmp(&keys[b])
            .then_with(|| assets[a].cmp(&assets[b]))
    });
    order
}

/// 缺陷阈值的默认值：`max(1 − pass_threshold, 0.01)`，舍入到 12 位小数（`1 − 0.95` 在二进制中是
/// 0.050000000000000044，舍入后为 0.05）。
pub fn default_defect_threshold(pass_threshold: f64) -> f64 {
    let d = ((1.0 - pass_threshold) * 1e12).round() / 1e12;
    d.max(0.01)
}

/// 发起批次的参数（契约 `ReviewBatchCreate`，selection 由调用方展开）。
#[derive(Clone, Debug, PartialEq)]
pub struct BatchParams {
    pub title: String,
    pub sample_rate: f64,
    pub pass_threshold: f64,
    pub defect_threshold: f64,
    pub sample_seed: String,
}

fn invalid_at(path: &str, message: impl Into<String>) -> DomainError {
    DomainError::InvalidAt {
        path: path.into(),
        message: message.into(),
    }
}

/// `(0, 1]` 中的比率。
pub fn check_rate(value: f64, path: &str) -> Result<(), DomainError> {
    if value.is_finite() && value > 0.0 && value <= 1.0 {
        Ok(())
    } else {
        Err(invalid_at(path, "must be greater than 0 and at most 1"))
    }
}

impl BatchParams {
    /// 校验并规范化：标题去掉首尾空白后 1–120 个字符；三个比率在 (0, 1]；种子 1–64 个字符。
    pub fn new(
        title: &str,
        sample_rate: f64,
        pass_threshold: f64,
        defect_threshold: Option<f64>,
        sample_seed: String,
    ) -> Result<Self, DomainError> {
        let title = title.trim();
        if title.is_empty() || title.chars().count() > BATCH_TITLE_MAX_CHARS {
            return Err(invalid_at(
                "title",
                format!("title must be 1 to {BATCH_TITLE_MAX_CHARS} characters"),
            ));
        }
        check_rate(sample_rate, "sample_rate")?;
        check_rate(pass_threshold, "pass_threshold")?;
        let defect_threshold =
            defect_threshold.unwrap_or_else(|| default_defect_threshold(pass_threshold));
        check_rate(defect_threshold, "defect_threshold")?;
        let n = sample_seed.chars().count();
        if n == 0 || n > SAMPLE_SEED_MAX_CHARS {
            return Err(invalid_at(
                "sample_seed",
                format!("sample_seed must be 1 to {SAMPLE_SEED_MAX_CHARS} characters"),
            ));
        }
        Ok(Self {
            title: title.to_string(),
            sample_rate,
            pass_threshold,
            defect_threshold,
            sample_seed,
        })
    }
}

/// 人工提交为抽中、尚无结论的成员记录的结论（按动作，不按结果状态）：verify、revert 与 clear 记录——新内容的哈希
/// 等于入批时的为 pass，否则为 fixed（内容为空而结果为 empty 的 verify、revert 同样记录，内容不同于入批修订，
/// 所以是 fixed）；save_draft（与自动填充、统一词条记录）不记录。
pub fn verdict_for(kind: CommitKind, new_hash: &str, entry_hash: &str) -> Option<BatchVerdict> {
    match kind {
        CommitKind::Verify | CommitKind::Revert | CommitKind::Clear => {
            Some(if new_hash == entry_hash {
                BatchVerdict::Pass
            } else {
                BatchVerdict::Fixed
            })
        }
        CommitKind::SaveDraft | CommitKind::AutoFill | CommitKind::Unify => None,
    }
}

/// 计算合格率与可否决定需要的批次计数。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VerdictCounts {
    /// 抽中数
    pub sampled: u64,
    /// 结论为 pending 的抽中成员（含 excluded）
    pub pending: u64,
    pub pass: u64,
    pub fixed: u64,
    /// 结论仍是 pending、但已不是 active 的抽中成员
    pub excluded: u64,
}

impl VerdictCounts {
    /// S：抽中数 − excluded（合格率的分母）。
    pub fn denominator(&self) -> u64 {
        self.sampled.saturating_sub(self.excluded)
    }

    /// U：仍为 pending、且是 active 的抽中成员。
    pub fn undecided(&self) -> u64 {
        self.pending.saturating_sub(self.excluded)
    }

    /// `pass / S`；还没有任何结论时为 None。
    pub fn pass_rate(&self) -> Option<f64> {
        let s = self.denominator();
        (self.pass + self.fixed > 0 && s > 0).then(|| self.pass as f64 / s as f64)
    }
}

/// 可否决定，以及现在决定的结果（契约 `ReviewBatch.decidable`、`outcome_if_decided`）：
/// `decidable = open ∧ S ≥ 1 ∧ (U = 0 ∨ (P + U) / S < pass_threshold)`；结果在 `U = 0 ∧ P / S ≥ pass_threshold`
/// 时为 passed，否则为 failed（后一种条件即「全部通过也达不到阈值」，可以提前判定失败）。不可决定时为 None。
pub fn decision(
    status: BatchStatus,
    counts: &VerdictCounts,
    pass_threshold: f64,
) -> Option<BatchOutcome> {
    let s = counts.denominator();
    if status != BatchStatus::Open || s == 0 {
        return None;
    }
    let (p, u) = (counts.pass as f64, counts.undecided());
    let s = s as f64;
    if u == 0 {
        return Some(if p / s >= pass_threshold {
            BatchOutcome::Passed
        } else {
            BatchOutcome::Failed
        });
    }
    ((p + u as f64) / s < pass_threshold).then_some(BatchOutcome::Failed)
}

/// 批次通过后，未抽中的成员能否升为 sampled（升级任务处理到该成员时判断）：资源为 active、当前修订仍等于入批修订、
/// 状态仍为 draft 或 derived、且不是其它 open 批次的成员（`in_open_batch`；决定之后名额已释放，成员可能已加入
/// 新的 open 批次，升级会让它在那个批次中同时是 sampled）。
pub fn promotion_eligible(
    status: AssetStatus,
    revision: u64,
    entry_revision: u64,
    state: ReviewState,
    in_open_batch: bool,
) -> bool {
    status == AssetStatus::Active
        && revision == entry_revision
        && matches!(state, ReviewState::Draft | ReviewState::Derived)
        && !in_open_batch
}

/// 人工提交是否为事后缺陷：资源为 sampled，且新内容的哈希与当前不同（只确认不修改不算）。
pub fn is_defect(state: ReviewState, current_hash: &str, new_hash: &str) -> bool {
    state == ReviewState::Sampled && current_hash != new_hash
}

/// batch_defects 问题的条件：批次为 passed ∧ defects ≥ 3 ∧ defects / promoted > defect_threshold。
pub fn defects_exceed(status: BatchStatus, defects: u64, promoted: u64, threshold: f64) -> bool {
    status == BatchStatus::Passed
        && defects >= MIN_DEFECTS
        && promoted > 0
        && defects as f64 / promoted as f64 > threshold
}

/// 升级与撤销写入的修订的 actor。
pub fn batch_actor(batch: BatchId) -> String {
    format!("batch:{batch}")
}

#[cfg(test)]
mod tests {
    use super::*;

    /// asset_id 为 32 个字节 n 的十六进制（`0101…01`）。
    fn asset(n: u8) -> AssetId {
        AssetId::from_digest(&[n; 32])
    }

    /// 固定的测试向量（种子、成员 → 名次与抽中的集合），由独立的 sha256 实现（Python hashlib）算出：
    /// `sorted(members, key=lambda m: sha256((seed + m).encode()).hexdigest())`。
    #[test]
    fn sampling_test_vectors() {
        assert_eq!(
            crate::hex_lower(&sample_key("seed-1", &asset(1))),
            "efe711d0224f284bbe19f9d59a0c605f1b454088b054ddc291d630f19b702d01"
        );
        let members: Vec<AssetId> = (1..=10).map(asset).collect();
        let cases: [(&str, f64, [u8; 10], &[u8]); 5] = [
            ("seed-1", 0.2, [10, 6, 2, 5, 9, 3, 4, 8, 7, 1], &[6, 10]),
            ("seed-1", 0.05, [10, 6, 2, 5, 9, 3, 4, 8, 7, 1], &[10]),
            (
                "another seed",
                0.3,
                [5, 10, 7, 1, 4, 2, 8, 3, 9, 6],
                &[5, 7, 10],
            ),
            (
                "seed-1",
                1.0,
                [10, 6, 2, 5, 9, 3, 4, 8, 7, 1],
                &[1, 2, 3, 4, 5, 6, 7, 8, 9, 10],
            ),
            (
                "种子",
                0.5,
                [6, 2, 9, 8, 3, 10, 4, 5, 7, 1],
                &[2, 3, 6, 8, 9],
            ),
        ];
        for (seed, rate, ranks, chosen) in cases {
            let order = sample_order(seed, &members);
            let by_rank: Vec<u8> = order.iter().map(|&i| i as u8 + 1).collect();
            assert_eq!(by_rank, ranks, "{seed}");
            let k = sample_count(members.len(), rate);
            let mut got: Vec<u8> = by_rank[..k].to_vec();
            got.sort_unstable();
            assert_eq!(got, chosen, "{seed} {rate}");
        }
        // 与成员的输入顺序无关
        let mut reversed = members.clone();
        reversed.reverse();
        let order = sample_order("seed-1", &reversed);
        let by_rank: Vec<AssetId> = order.iter().map(|&i| reversed[i].clone()).collect();
        let expected: Vec<AssetId> = sample_order("seed-1", &members)
            .iter()
            .map(|&i| members[i].clone())
            .collect();
        assert_eq!(by_rank, expected);
    }

    #[test]
    fn sample_count_table() {
        let cases = [
            (0, 0.5, 0),
            (1, 0.01, 1),
            (10, 0.01, 1),
            (3, 0.5, 2),
            (100, 0.07, 7),
            (100, 0.071, 8),
            (10_000, 0.02, 200),
            (10_001, 0.02, 201),
            (100_000, 0.02, 2_000),
            (7, 1.0, 7),
            (1_000, 0.333, 333),
        ];
        for (n, rate, k) in cases {
            assert_eq!(sample_count(n, rate), k, "{n} × {rate}");
        }
    }

    #[test]
    fn entry_skip_table() {
        use AssetStatus::*;
        use ReviewState as R;
        let cases = [
            (Active, R::Draft, false, None),
            (Active, R::Derived, false, None),
            (Active, R::Empty, false, Some(EntrySkip::State)),
            (Active, R::Verified, false, Some(EntrySkip::State)),
            (Active, R::Sampled, false, Some(EntrySkip::State)),
            (Active, R::Draft, true, Some(EntrySkip::InOpenBatch)),
            (Active, R::Verified, true, Some(EntrySkip::InOpenBatch)),
            (Trashed, R::Draft, false, Some(EntrySkip::Inactive)),
            (Trashed, R::Verified, true, Some(EntrySkip::Inactive)),
        ];
        for (status, state, open, expected) in cases {
            assert_eq!(
                entry_skip(status, state, open),
                expected,
                "{status:?} {state:?} {open}"
            );
        }
    }

    /// 结论表（按动作）：verify / revert / clear 记录，save_draft 与自动填充不记录。内容为空的 verify（结果为
    /// empty）同样记录，内容与入批时不同，所以是 fixed。
    #[test]
    fn verdict_table() {
        use CommitKind::*;
        let (entry, other, empty) = ("h-entry", "h-other", "h-empty-doc");
        let cases = [
            (Verify, entry, Some(BatchVerdict::Pass)),
            (Verify, other, Some(BatchVerdict::Fixed)),
            (Verify, empty, Some(BatchVerdict::Fixed)),
            (Revert, entry, Some(BatchVerdict::Pass)),
            (Revert, other, Some(BatchVerdict::Fixed)),
            (Revert, empty, Some(BatchVerdict::Fixed)),
            (Clear, empty, Some(BatchVerdict::Fixed)),
            (SaveDraft, entry, None),
            (SaveDraft, other, None),
            (SaveDraft, empty, None),
            (AutoFill, other, None),
            (Unify, entry, None),
            (Unify, other, None),
        ];
        for (kind, hash, expected) in cases {
            assert_eq!(verdict_for(kind, hash, entry), expected, "{kind:?} {hash}");
        }
    }

    fn counts(sampled: u64, pending: u64, pass: u64, fixed: u64, excluded: u64) -> VerdictCounts {
        VerdictCounts {
            sampled,
            pending,
            pass,
            fixed,
            excluded,
        }
    }

    #[test]
    fn decision_table() {
        use BatchOutcome::{Failed, Passed};
        use BatchStatus::{Cancelled, Open};
        let cases = [
            // 名称, 状态, 计数, 阈值, 结果
            ("全部通过", Open, counts(10, 0, 10, 0, 0), 0.9, Some(Passed)),
            (
                "正好等于阈值",
                Open,
                counts(20, 0, 19, 1, 0),
                0.95,
                Some(Passed),
            ),
            (
                "低于阈值",
                Open,
                counts(20, 0, 18, 2, 0),
                0.95,
                Some(Failed),
            ),
            (
                "还有 pending、仍可能通过",
                Open,
                counts(20, 1, 18, 1, 0),
                0.95,
                None,
            ),
            (
                "提前失败：全部通过也不够",
                Open,
                counts(20, 5, 13, 2, 0),
                0.95,
                Some(Failed),
            ),
            (
                "提前失败的边界：(P+U)/S 等于阈值时不能提前判定",
                Open,
                counts(20, 2, 17, 1, 0),
                0.95,
                None,
            ),
            (
                "excluded 不计入分母",
                Open,
                counts(20, 2, 18, 0, 2),
                1.0,
                Some(Passed),
            ),
            (
                "excluded 之外的 pending 仍要等",
                Open,
                counts(20, 3, 17, 0, 2),
                1.0,
                None,
            ),
            (
                "全部 excluded：S = 0",
                Open,
                counts(3, 3, 0, 0, 3),
                0.5,
                None,
            ),
            ("没有结论：U = S", Open, counts(5, 5, 0, 0, 0), 1.0, None),
            (
                "不是 open",
                BatchStatus::Passed,
                counts(10, 0, 10, 0, 0),
                0.9,
                None,
            ),
            ("cancelled", Cancelled, counts(10, 0, 10, 0, 0), 0.9, None),
            (
                "failed",
                BatchStatus::Failed,
                counts(10, 0, 1, 9, 0),
                0.9,
                None,
            ),
        ];
        for (name, status, c, threshold, expected) in cases {
            assert_eq!(decision(status, &c, threshold), expected, "{name}");
        }
    }

    #[test]
    fn pass_rate_table() {
        assert_eq!(counts(10, 10, 0, 0, 0).pass_rate(), None, "没有结论");
        assert_eq!(counts(10, 9, 0, 1, 0).pass_rate(), Some(0.0));
        assert_eq!(
            counts(10, 5, 4, 1, 2).pass_rate(),
            Some(0.5),
            "4 / (10 − 2)"
        );
        assert_eq!(counts(4, 0, 4, 0, 0).pass_rate(), Some(1.0));
        assert_eq!(counts(10, 5, 4, 1, 2).undecided(), 3);
    }

    #[test]
    fn promotion_eligibility_table() {
        use AssetStatus::*;
        use ReviewState as R;
        let cases = [
            ("未改动的草稿", Active, 3, 3, R::Draft, false, true),
            ("derived", Active, 3, 3, R::Derived, false, true),
            (
                "修订变化（自动填充覆盖或人工保存）",
                Active,
                4,
                3,
                R::Draft,
                false,
                false,
            ),
            (
                "状态变化（已确认）",
                Active,
                4,
                3,
                R::Verified,
                false,
                false,
            ),
            (
                "状态变化（修订相同不会发生，仍按状态判断）",
                Active,
                3,
                3,
                R::Verified,
                false,
                false,
            ),
            ("回收站", Trashed, 3, 3, R::Draft, false, false),
            ("已被别的批次升级", Active, 4, 3, R::Sampled, false, false),
            ("已加入其它 open 批次", Active, 3, 3, R::Draft, true, false),
            (
                "已加入其它 open 批次（derived）",
                Active,
                3,
                3,
                R::Derived,
                true,
                false,
            ),
        ];
        for (name, status, rev, entry, state, in_open, expected) in cases {
            assert_eq!(
                promotion_eligible(status, rev, entry, state, in_open),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn defect_rules() {
        assert!(is_defect(ReviewState::Sampled, "a", "b"));
        assert!(!is_defect(ReviewState::Sampled, "a", "a"), "只确认不修改");
        assert!(!is_defect(ReviewState::Draft, "a", "b"), "不是 sampled");
        assert!(!is_defect(ReviewState::Verified, "a", "b"));
        use BatchStatus::*;
        let cases = [
            ("缺陷率超过阈值", Passed, 3, 50, 0.05, true),
            ("不足 3 个", Passed, 2, 10, 0.05, false),
            ("等于阈值不算超过", Passed, 5, 100, 0.05, false),
            ("刚超过", Passed, 6, 100, 0.05, true),
            ("缺陷率低", Passed, 3, 1000, 0.05, false),
            ("已撤销", Revoked, 10, 10, 0.05, false),
            ("没有升级的成员", Passed, 3, 0, 0.05, false),
        ];
        for (name, status, defects, promoted, threshold, expected) in cases {
            assert_eq!(
                defects_exceed(status, defects, promoted, threshold),
                expected,
                "{name}"
            );
        }
    }

    #[test]
    fn default_defect_threshold_table() {
        assert_eq!(default_defect_threshold(0.95), 0.05);
        assert_eq!(default_defect_threshold(0.9), 0.1);
        assert_eq!(default_defect_threshold(0.995), 0.01, "下限 0.01");
        assert_eq!(default_defect_threshold(1.0), 0.01);
        assert_eq!(default_defect_threshold(0.5), 0.5);
    }

    #[test]
    fn params_validation() {
        let ok = BatchParams::new(" 第一批 ", 0.02, 0.95, None, "s".into()).unwrap();
        assert_eq!(ok.title, "第一批");
        assert_eq!(ok.defect_threshold, 0.05);
        let path = |r: Result<BatchParams, DomainError>| match r {
            Err(DomainError::InvalidAt { path, .. }) => path,
            other => panic!("{other:?}"),
        };
        assert_eq!(
            path(BatchParams::new("  ", 0.1, 0.9, None, "s".into())),
            "title"
        );
        assert_eq!(
            path(BatchParams::new(
                &"x".repeat(121),
                0.1,
                0.9,
                None,
                "s".into()
            )),
            "title"
        );
        assert!(BatchParams::new(&"字".repeat(120), 0.1, 0.9, None, "s".into()).is_ok());
        for bad in [0.0, -0.1, 1.01, f64::NAN] {
            assert_eq!(
                path(BatchParams::new("t", bad, 0.9, None, "s".into())),
                "sample_rate"
            );
            assert_eq!(
                path(BatchParams::new("t", 0.1, bad, None, "s".into())),
                "pass_threshold"
            );
            assert_eq!(
                path(BatchParams::new("t", 0.1, 0.9, Some(bad), "s".into())),
                "defect_threshold"
            );
        }
        assert_eq!(
            path(BatchParams::new("t", 0.1, 0.9, None, String::new())),
            "sample_seed"
        );
        assert_eq!(
            path(BatchParams::new("t", 0.1, 0.9, None, "s".repeat(65))),
            "sample_seed"
        );
    }

    #[test]
    fn names_round_trip() {
        for s in BatchStatus::ALL {
            assert_eq!(BatchStatus::parse(s.as_str()), Some(s));
        }
        for v in BatchVerdict::ALL {
            assert_eq!(BatchVerdict::parse(v.as_str()), Some(v));
        }
        for p in Promotion::ALL {
            assert_eq!(Promotion::parse(p.as_str()), Some(p));
        }
        assert_eq!(BatchOutcome::Failed.status(), BatchStatus::Failed);
        assert_eq!(
            batch_actor(BatchId(ulid::Ulid(1))),
            "batch:00000000000000000000000001"
        );
    }
}
