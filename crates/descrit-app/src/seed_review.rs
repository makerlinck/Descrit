//! 开发用：`dev-seed --count N --baselines --review`。在 `--baselines` 的基础上写入审核相关的
//! 数据，规模按 10 万资源给出（`ReviewPlan::for_count` 按资源数等比缩放，便于在测试中用小库验证）：
//!
//! - 2 000 个 unknown 词条，各被 1–5 个基准使用（写入资源时经 `BaselineCommitter` 放进内容，问题由每批的
//!   `sync_issues` 打开）；verified 的资源中 30% 有一条待审提议（约 9 000 个 pending_proposals 问题）；
//! - 3 个参考词库，各 15 万个像 booru 标签的名称（`import_reference_vocabulary`）；
//! - 500 个实体，各 1 个身份词条与 10 个固有属性（`create_entity`）；
//! - 1 万个等价组，其中 2 000 组含两个资源库词条（`add_equivalence`；组的词条避开最常见的 100 个合成词条，
//!   性能测试可以在它们上面自己记录等价）；
//! - 5 个批次：1 万成员的 open 批次（抽中 2%，一半已有结论），以及通过（升级任务已完成）、失败、取消、撤销
//!   （撤销任务已完成）各一个（`create_review_batch`、`commit_baseline`、`decide_review_batch`、任务的
//!   `run_job_step`）；
//! - 10 万个已解决的历史问题（`Tx::insert_issue`，时间分布在过去两年内），用于分页测量。
//!
//! 全部经过用例或存储端口写入，计数与问题由真实路径维护（启动检查核对）。

use std::collections::{HashSet, VecDeque};
use std::fmt;

use descrit_domain::{
    AssetId, BaselineContent, BatchId, CategoryPreset, EntityKind, Issue, IssueId, IssueKind,
    IssueSubject, JobId, ReferenceFormat, ResourceClass, TermId, Timestamp,
};

use crate::baseline::load_content;
use crate::seed::{ReviewRows, SEED_TERMS, SplitMix64, seed_term_name};
use crate::{
    App, AppError, AppResult, BaselineCommitRequest, BatchCreate, CsvOptions, EntityCreate,
    MemberRef, ReferenceImport, Step,
};

/// 10 万资源时的规模。
const FULL: u64 = 100_000;

/// `--review` 的规模。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReviewPlan {
    pub unknown_terms: usize,
    pub vocabularies: usize,
    pub vocabulary_names: usize,
    pub entities: usize,
    pub groups: usize,
    pub two_library_groups: usize,
    pub open_batch_members: usize,
    /// 另外 4 个批次（通过、失败、取消、撤销）各自的成员数
    pub other_batch_members: usize,
    pub historical_issues: usize,
}

impl ReviewPlan {
    /// 10 万资源时为计划的规模；其它资源数等比缩放（每项至少 1，参考词库至少 100 个名称）。
    pub fn for_count(count: u64) -> Self {
        let f = |full: usize, min: usize| -> usize {
            ((full as u128 * u128::from(count)).div_ceil(u128::from(FULL)) as usize).max(min)
        };
        Self {
            unknown_terms: f(2_000, 1),
            vocabularies: 3,
            vocabulary_names: f(150_000, 100),
            entities: f(500, 1),
            groups: f(10_000, 2),
            two_library_groups: f(2_000, 1),
            open_batch_members: f(10_000, 2),
            other_batch_members: f(2_000, 2),
            historical_issues: f(100_000, 1),
        }
    }
}

/// `--review` 写入的数据量。
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ReviewSeedReport {
    pub unknown_terms: usize,
    pub reference_terms: usize,
    pub entities: usize,
    pub groups: usize,
    pub two_library_groups: usize,
    pub batches: usize,
    pub open_batch_members: usize,
    pub verdicts: usize,
    pub historical_issues: usize,
}

impl fmt::Display for ReviewSeedReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "review: {} unknown terms, {} reference terms, {} entities, {} equivalence groups \
             ({} with two library terms), {} review batches (open: {} members, {} verdicts), \
             {} resolved issues",
            self.unknown_terms,
            self.reference_terms,
            self.entities,
            self.groups,
            self.two_library_groups,
            self.batches,
            self.open_batch_members,
            self.verdicts,
            self.historical_issues
        )
    }
}

const SYLLABLES: [&str; 40] = [
    "ha", "ir", "lo", "ng", "bl", "ue", "re", "d", "ey", "es", "sk", "t", "ri", "bb", "on", "sm",
    "il", "e", "so", "gi", "rl", "bo", "y", "ca", "ea", "rs", "wh", "ite", "ba", "ck", "gr", "ou",
    "nd", "ho", "ld", "in", "g", "sh", "oe", "dr",
];

/// 像 booru 标签的名称（1–3 个由音节拼成的词，以下划线连接；不含数字，不会与合成词条 `seed_t…` 同名），按
/// 生成顺序；次数近似 Zipf 分布，来源分类含 0/1/3/4/5/9。返回 CSV 与不是 exclude（9）的名称。
fn vocabulary_csv(seed: u64, n: usize) -> (String, Vec<String>) {
    let mut rng = SplitMix64(seed);
    let mut below = |n: u64| rng.next() % n;
    let mut seen = HashSet::with_capacity(n);
    let mut out = String::with_capacity(n * 24);
    let mut usable = Vec::with_capacity(n);
    let categories = ["0", "0", "0", "0", "0", "0", "4", "4", "1", "9", "3", "5"];
    while seen.len() < n {
        let words = 1 + below(3);
        let mut name = String::new();
        for w in 0..words {
            if w > 0 {
                name.push('_');
            }
            for _ in 0..1 + below(3) {
                name.push_str(SYLLABLES[below(SYLLABLES.len() as u64) as usize]);
            }
        }
        if !seen.insert(name.clone()) {
            continue;
        }
        let rank = seen.len() as f64;
        let count = (1e6 / rank.powf(0.9)) as u64;
        let category = categories[below(categories.len() as u64) as usize];
        out.push_str(&format!("{name},{category},{count}\r\n"));
        if category != "9" {
            usable.push(name);
        }
    }
    (out, usable)
}

/// 合成词条的分类（与 `seed_terms` 相同）：i % 50 在 40..=44 为 character，0..=39 为 general。
fn is_character(i: usize) -> bool {
    (40..=44).contains(&(i % 50))
}

impl App {
    /// `dev-seed --count N --baselines --review`：先写入资源、基准与提议（同 `dev_seed(count, true)`，另加未知
    /// 词条与 verified 资源的提议），再写入参考词库、实体、等价组、批次与历史问题。返回写入的资源数与附加数据量。
    pub fn dev_seed_review(&self, count: u64) -> AppResult<(u64, ReviewSeedReport)> {
        let plan = ReviewPlan::for_count(count);
        let mut rng = SplitMix64(0x5EED_0000_0000_0001 ^ count);
        let mut rows = ReviewRows::default();
        let mut uses = 0;
        for i in 0..plan.unknown_terms {
            for _ in 0..1 + rng.next() % 5 {
                rows.unknown.push_back(format!("seed_unknown_{i:05}"));
                uses += 1;
            }
        }
        let written = self.seed_assets(count, true, Some(&mut rows))?;
        if !rows.unknown.is_empty() {
            return Err(AppError::Internal(format!(
                "only {} of {uses} unknown term uses fit into {count} assets",
                uses - rows.unknown.len()
            )));
        }
        let mut report = ReviewSeedReport {
            unknown_terms: plan.unknown_terms,
            ..Default::default()
        };
        let vocabulary = self.seed_vocabularies(&plan, &mut report)?;
        let terms = self.seed_term_ids()?;
        let identity = self.seed_entities(&plan, &terms, &mut rng, &mut report)?;
        self.seed_groups(&plan, &terms, &identity, &vocabulary, &mut report)?;
        self.seed_batches(&plan, rows.drafts, &mut report)?;
        self.seed_history(&plan, &terms, &mut rng, &mut report)?;
        Ok((written, report))
    }

    fn seed_vocabularies(
        &self,
        plan: &ReviewPlan,
        report: &mut ReviewSeedReport,
    ) -> AppResult<Vec<(descrit_domain::VocabularyId, Vec<String>)>> {
        let mut out = Vec::new();
        for v in 0..plan.vocabularies {
            let (csv, usable) = vocabulary_csv(0xB00B_0000 + v as u64, plan.vocabulary_names);
            let id = self.import_reference_vocabulary(ReferenceImport {
                name: format!("seed-vocabulary-{v}"),
                format: ReferenceFormat::Csv,
                csv: CsvOptions {
                    has_header: false,
                    name_column: 0,
                    category_column: Some(1),
                    count_column: Some(2),
                },
                enabled: true,
                category_preset: CategoryPreset::Booru,
                note: Some("dev-seed --review".into()),
                file_name: Some(format!("seed-vocabulary-{v}.csv")),
                bytes: csv.into_bytes(),
            })?;
            report.reference_terms += plan.vocabulary_names;
            out.push((id, usable));
        }
        Ok(out)
    }

    /// 合成词条的 ID（按编号）。
    fn seed_term_ids(&self) -> AppResult<Vec<TermId>> {
        let mut tx = self.ports.store.begin()?;
        (0..SEED_TERMS)
            .map(|i| {
                let name = seed_term_name(i);
                Ok(tx
                    .term_by_name(&name)?
                    .ok_or_else(|| AppError::Internal(format!("seed term {name} is missing")))?
                    .id)
            })
            .collect()
    }

    /// 实体：身份词条取编号 100 起的 character 合成词条，固有属性为 10 个随机的合成词条。返回身份词条的编号。
    fn seed_entities(
        &self,
        plan: &ReviewPlan,
        terms: &[TermId],
        rng: &mut SplitMix64,
        report: &mut ReviewSeedReport,
    ) -> AppResult<HashSet<usize>> {
        let identity: Vec<usize> = (100..SEED_TERMS)
            .filter(|i| is_character(*i))
            .take(plan.entities)
            .collect();
        for (k, &i) in identity.iter().enumerate() {
            let mut intrinsics = Vec::with_capacity(10);
            while intrinsics.len() < 10 {
                let t = terms[100 + (rng.next() as usize) % (SEED_TERMS - 100)];
                if t != terms[i] && !intrinsics.contains(&t) {
                    intrinsics.push(t);
                }
            }
            self.create_entity(EntityCreate {
                kind: EntityKind::Character,
                name: format!("seed_entity_{k:04}"),
                note: None,
                terms: vec![terms[i]],
                intrinsics,
            })?;
            report.entities += 1;
        }
        Ok(identity.into_iter().collect())
    }

    /// 等价组：每组一个第一个参考词库的参考词条（名称各不相同）；其中 `two_library_groups` 组含两个资源库词条
    /// （编号 100 起的 general 合成词条，成对），其余各含一个（其它合成词条，不含身份词条）。按等价类的蕴含会
    /// 成环的一对（409）跳过，换下一对。
    fn seed_groups(
        &self,
        plan: &ReviewPlan,
        terms: &[TermId],
        identity: &HashSet<usize>,
        vocabularies: &[(descrit_domain::VocabularyId, Vec<String>)],
        report: &mut ReviewSeedReport,
    ) -> AppResult<()> {
        let (vocabulary, names) = &vocabularies[0];
        let mut references = VecDeque::new();
        {
            let mut tx = self.ports.store.begin()?;
            for name in names.iter().take(plan.groups) {
                if let Some(r) = tx.reference_terms_named(name, &[*vocabulary])?.first() {
                    references.push_back(r.id);
                }
            }
        }
        if references.len() < plan.groups {
            return Err(AppError::Internal(format!(
                "only {} reference terms for {} groups",
                references.len(),
                plan.groups
            )));
        }
        let mut pool = (100..SEED_TERMS).filter(|i| !identity.contains(i));
        let mut general = (100..SEED_TERMS).filter(|i| !identity.contains(i) && i % 50 < 40);
        let mut used = HashSet::new();
        let next = |it: &mut dyn Iterator<Item = usize>, used: &mut HashSet<usize>| loop {
            match it.next() {
                Some(i) if used.insert(i) => break Some(i),
                Some(_) => {}
                None => break None,
            }
        };
        while report.two_library_groups < plan.two_library_groups {
            let (Some(a), Some(b)) = (next(&mut general, &mut used), next(&mut general, &mut used))
            else {
                return Err(AppError::Internal(
                    "not enough seed terms for groups".into(),
                ));
            };
            match self.add_equivalence(MemberRef::Library(terms[a]), MemberRef::Library(terms[b])) {
                Ok(_) => {}
                // 按等价类的蕴含会成环（合成的蕴含关系连接了这两个词条）：换下一对
                Err(AppError::Conflict(_)) => continue,
                Err(e) => return Err(e),
            }
            let r = references.pop_front().expect("checked above");
            self.add_equivalence(MemberRef::Library(terms[a]), MemberRef::Reference(r))?;
            report.two_library_groups += 1;
            report.groups += 1;
        }
        while report.groups < plan.groups {
            let Some(a) = next(&mut pool, &mut used) else {
                return Err(AppError::Internal(
                    "not enough seed terms for groups".into(),
                ));
            };
            let r = references.pop_front().expect("checked above");
            self.add_equivalence(MemberRef::Library(terms[a]), MemberRef::Reference(r))?;
            report.groups += 1;
        }
        Ok(())
    }

    /// 执行一个任务直到结束（dev-seed 没有调度器）。
    fn seed_run_job(&self, job: JobId) -> AppResult<()> {
        if self.claim_next_job(&[ResourceClass::Cpu])? != Some(job) {
            return Err(AppError::Internal(format!("job {job} is not runnable")));
        }
        while let Step::Continue(_) = self.run_job_step(job)? {}
        Ok(())
    }

    /// 人工确认当前内容；`fix` 时先加一个内容中没有的合成词条（结论为 fixed；不新建 unknown 词条）。
    fn seed_confirm(&self, asset: &AssetId, fix: bool) -> AppResult<()> {
        let (revision, mut content): (u64, BaselineContent) = {
            let mut tx = self.ports.store.begin()?;
            let b = tx
                .baseline(asset)?
                .ok_or_else(|| AppError::Internal(format!("baseline of {asset}")))?;
            (b.revision, load_content(tx.as_mut(), &b.content_hash)?)
        };
        if fix
            && let Some(t) = (0..SEED_TERMS)
                .rev()
                .map(seed_term_name)
                .find(|t| !content.tags.contains(t))
        {
            content.tags.push(t);
        }
        self.commit_baseline(
            asset,
            BaselineCommitRequest::Verify {
                expected_revision: revision,
                content,
                reject: vec![],
                accept: vec![],
            },
        )?;
        Ok(())
    }

    fn seed_batch(&self, title: &str, members: &[AssetId], threshold: f64) -> AppResult<BatchId> {
        self.create_review_batch(
            BatchCreate {
                title: title.into(),
                sample_rate: 0.02,
                pass_threshold: threshold,
                defect_threshold: None,
                sample_seed: Some(format!("seed-{title}")),
            },
            members,
        )
    }

    /// 批次的抽中成员（按名次）。
    fn seed_sampled(&self, batch: BatchId, members: &[AssetId]) -> AppResult<Vec<AssetId>> {
        let mut tx = self.ports.store.begin()?;
        let mut sampled = Vec::new();
        for a in members {
            if let Some(m) = tx.batch_member(batch, a)?
                && m.sampled
            {
                sampled.push((m.sample_rank, a.clone()));
            }
        }
        sampled.sort();
        Ok(sampled.into_iter().map(|(_, a)| a).collect())
    }

    /// 5 个批次：open（`open_batch_members` 个成员，抽中的一半已确认，其中十分之一为 fixed）、通过（抽中的全部
    /// 确认，升级任务已完成）、失败（抽中的十分之一为 fixed，提前判定失败，开 batch_failed）、取消、撤销（通过并
    /// 升级后撤销，撤销任务已完成）。成员取自 active 的草稿，互不重叠；抽样率 2%。
    fn seed_batches(
        &self,
        plan: &ReviewPlan,
        drafts: Vec<AssetId>,
        report: &mut ReviewSeedReport,
    ) -> AppResult<()> {
        let need = plan.open_batch_members + 4 * plan.other_batch_members;
        if drafts.len() < need {
            return Err(AppError::Internal(format!(
                "{} drafts for {need} batch members",
                drafts.len()
            )));
        }
        let mut chunks = drafts.chunks(plan.other_batch_members);
        let mut take = || chunks.next().expect("checked above").to_vec();
        // 通过：抽中的全部确认，升级
        let members = take();
        let passed = self.seed_batch("passed", &members, 0.9)?;
        for a in self.seed_sampled(passed, &members)? {
            self.seed_confirm(&a, false)?;
        }
        self.decide_review_batch(passed)?;
        self.seed_run_job(self.seed_job_of(passed)?)?;
        // 失败：抽中的十分之一（至少一个）为 fixed，阈值 0.95 时提前判定失败（(P + U) / S ≤ 0.9）
        let members = take();
        let failed = self.seed_batch("failed", &members, 0.95)?;
        let sampled = self.seed_sampled(failed, &members)?;
        for a in sampled.iter().take(sampled.len().div_ceil(10)) {
            self.seed_confirm(a, true)?;
        }
        self.decide_review_batch(failed)?;
        // 取消
        let members = take();
        let cancelled = self.seed_batch("cancelled", &members, 0.9)?;
        self.cancel_review_batch(cancelled)?;
        // 撤销：通过、升级、撤销
        let members = take();
        let revoked = self.seed_batch("revoked", &members, 0.9)?;
        for a in self.seed_sampled(revoked, &members)? {
            self.seed_confirm(&a, false)?;
        }
        self.decide_review_batch(revoked)?;
        self.seed_run_job(self.seed_job_of(revoked)?)?;
        self.revoke_review_batch(revoked)?;
        self.seed_run_job(self.seed_job_of(revoked)?)?;
        // open：抽中的一半已有结论（十分之一为 fixed）
        let members: Vec<AssetId> = drafts[need - plan.open_batch_members..need].to_vec();
        let open = self.seed_batch("open", &members, 0.9)?;
        let sampled = self.seed_sampled(open, &members)?;
        for (k, a) in sampled.iter().take(sampled.len() / 2).enumerate() {
            self.seed_confirm(a, k.is_multiple_of(10))?;
            report.verdicts += 1;
        }
        report.batches = 5;
        report.open_batch_members = members.len();
        Ok(())
    }

    fn seed_job_of(&self, batch: BatchId) -> AppResult<JobId> {
        let mut tx = self.ports.store.begin()?;
        tx.review_batch(batch)?
            .and_then(|b| b.job_id)
            .ok_or_else(|| AppError::Internal(format!("review batch {batch} has no job")))
    }

    /// 已解决的历史问题：四分之三为资源的 pending_proposals、四分之一为合成词条的 unknown_terms，打开时间分布在
    /// 过去两年内，解决于打开后的 30 天内（不晚于现在）。每 1 万个一个事务。
    fn seed_history(
        &self,
        plan: &ReviewPlan,
        terms: &[TermId],
        rng: &mut SplitMix64,
        report: &mut ReviewSeedReport,
    ) -> AppResult<()> {
        let now = self.ports.clock.now();
        let assets: Vec<AssetId> = {
            let mut tx = self.ports.store.begin()?;
            tx.assets_with_terms(&terms[..1])?
                .into_iter()
                .map(|(a, _)| a)
                .collect()
        };
        if assets.is_empty() {
            return Err(AppError::Internal("no seeded assets for issues".into()));
        }
        const DAY: i64 = 86_400_000;
        let mut left = plan.historical_issues;
        while left > 0 {
            let n = left.min(10_000);
            let mut tx = self.ports.store.begin()?;
            for k in 0..n {
                let r = rng.next();
                let (kind, subject) = if k % 4 == 0 {
                    (
                        IssueKind::UnknownTerms,
                        IssueSubject::Term(terms[(r as usize) % terms.len()]),
                    )
                } else {
                    (
                        IssueKind::PendingProposals,
                        IssueSubject::Asset(assets[(r as usize) % assets.len()].clone()),
                    )
                };
                let opened = now.add_millis(-(((r >> 20) % (730 * DAY as u64)) as i64));
                let closed = Timestamp::from_unix_millis(
                    (opened.unix_millis() + ((r >> 8) % (30 * DAY as u64)) as i64)
                        .min(now.unix_millis()),
                );
                let mut issue =
                    Issue::open(IssueId(self.ports.ids.ulid()), kind, subject, None, opened);
                issue.condition_gone(closed);
                tx.insert_issue(&issue)?;
            }
            tx.commit()?;
            left -= n;
            report.historical_issues += n;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testing::Harness;
    use descrit_domain::{BatchStatus, IssueStatus, ReviewState};

    #[test]
    fn plan_scales_with_the_asset_count() {
        let full = ReviewPlan::for_count(100_000);
        assert_eq!(
            full,
            ReviewPlan {
                unknown_terms: 2_000,
                vocabularies: 3,
                vocabulary_names: 150_000,
                entities: 500,
                groups: 10_000,
                two_library_groups: 2_000,
                open_batch_members: 10_000,
                other_batch_members: 2_000,
                historical_issues: 100_000,
            }
        );
        let small = ReviewPlan::for_count(2_000);
        assert_eq!(
            (small.groups, small.open_batch_members, small.entities),
            (200, 200, 10)
        );
    }

    /// 小规模的 `--review`（内存端口）：各项数据都按计划写入，问题与批次的计数由真实路径维护（内存端口在每次
    /// 提交时核对计数）。
    #[test]
    fn seeds_review_data_through_the_use_cases() {
        let h = Harness::new();
        let (n, report) = h.app.dev_seed_review(1_000).unwrap();
        assert_eq!(n, 1_000);
        let plan = ReviewPlan::for_count(1_000);
        let s = h.state();
        let unknown: Vec<_> = s
            .terms
            .values()
            .filter(|t| t.name.starts_with("seed_unknown_"))
            .collect();
        assert_eq!(unknown.len(), plan.unknown_terms);
        for t in &unknown {
            assert_eq!(t.category, descrit_domain::TermCategory::Unknown);
            assert!((1..=5).contains(&h.usage(t.id)), "{}", t.name);
        }
        // 另有假模型登记的参考词库
        let seeded: Vec<_> = s
            .vocabularies
            .values()
            .filter(|v| v.name.starts_with("seed-vocabulary-"))
            .collect();
        assert_eq!(seeded.len(), 3);
        for v in seeded {
            assert_eq!(v.term_count as usize, plan.vocabulary_names);
        }
        assert_eq!(s.entities.len(), plan.entities);
        assert_eq!(s.equivalence_groups.len(), plan.groups);
        let two_library = s
            .equivalence_groups
            .keys()
            .filter(|g| {
                s.equivalence_members
                    .iter()
                    .filter(|(m, gg)| *gg == *g && matches!(m, MemberRef::Library(_)))
                    .count()
                    == 2
            })
            .count();
        assert_eq!(two_library, plan.two_library_groups);
        let status = |st: BatchStatus| s.batches.values().filter(|b| b.status == st).count();
        assert_eq!(
            [
                status(BatchStatus::Open),
                status(BatchStatus::Passed),
                status(BatchStatus::Failed),
                status(BatchStatus::Cancelled),
                status(BatchStatus::Revoked)
            ],
            [1, 1, 1, 1, 1]
        );
        let open = s
            .batches
            .values()
            .find(|b| b.status == BatchStatus::Open)
            .unwrap();
        let members: Vec<_> = s
            .batch_members
            .values()
            .filter(|m| m.batch == open.id)
            .collect();
        assert_eq!(members.len(), plan.open_batch_members);
        let sampled = members.iter().filter(|m| m.sampled).count();
        let decided = members
            .iter()
            .filter(|m| {
                m.verdict
                    .is_some_and(|v| v != descrit_domain::BatchVerdict::Pending)
            })
            .count();
        assert_eq!(decided, sampled / 2);
        assert_eq!(report.verdicts, decided);
        assert!(
            s.baselines
                .values()
                .any(|b| b.review_state == ReviewState::Sampled)
        );
        let resolved = s
            .issues
            .values()
            .filter(|i| i.status == IssueStatus::Resolved)
            .count();
        assert!(resolved >= plan.historical_issues);
        let open_unknown = s
            .issues
            .values()
            .filter(|i| i.kind == IssueKind::UnknownTerms && i.status == IssueStatus::Open)
            .count();
        assert_eq!(open_unknown, plan.unknown_terms);
        // 约 30% 的 verified 资源有待审提议
        let verified: Vec<_> = s
            .baselines
            .iter()
            .filter(|(_, b)| b.review_state == ReviewState::Verified)
            .collect();
        let with_proposal = verified
            .iter()
            .filter(|(a, _)| {
                s.proposals.values().any(|p| {
                    &p.asset_id == *a && p.status == descrit_domain::ProposalStatus::Pending
                })
            })
            .count();
        let share = with_proposal as f64 / verified.len() as f64;
        assert!((0.2..0.4).contains(&share), "{share}");
    }
}
